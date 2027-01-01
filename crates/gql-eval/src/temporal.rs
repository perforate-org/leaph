//! Dates, times and durations: what they have of each other, and how they add up.
//!
//! A duration is a number of months and a number of nanoseconds. A day of it is always 24 hours.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "every kind of value that is no date, time or duration is left to the caller"
)]

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, ValueType};
use leaph_gql::spelling::Kind;
use leaph_gql::value::temporal::{days_in_month, days_to_ymd, ymd_to_days};

use crate::scalar::{ExprEvaluationError, numeric_to_i128};
use crate::wrong::Beyond;

const SECONDS_PER_DAY: i64 = 86_400;
const NANOS_PER_SECOND: u64 = 1_000_000_000;
const NANOS_PER_DAY: i64 = 86_400_000_000_000;

/// The days of the parts of a month, where one is not whole.
const DAYS_PER_MONTH: i128 = 30;

/// A date and time: the seconds since 1970 and the nanoseconds of the clock where it was told, and
/// the seconds that this clock is ahead of UTC.
#[derive(Clone, Copy)]
pub(crate) struct Moment {
    local: i64,
    nanos: u32,
    offset: i32,
}

impl Moment {
    /// The moment that `value` is, if it has a date.
    pub(crate) fn of(value: &Value) -> Option<Self> {
        let (local, nanos, offset) = match value {
            Value::Date(days) => (i64::from(*days).checked_mul(SECONDS_PER_DAY)?, 0, 0),
            Value::DateTime(seconds, nanos) | Value::LocalDateTime(seconds, nanos) => {
                (*seconds, *nanos, 0)
            }
            Value::ZonedDateTime(seconds, nanos, offset) => {
                (seconds.checked_add(i64::from(*offset))?, *nanos, *offset)
            }
            _ => return None,
        };
        Some(Self {
            local,
            nanos,
            offset,
        })
    }

    /// Its date.
    pub(crate) fn date(self) -> Option<Value> {
        let days = self.local.div_euclid(SECONDS_PER_DAY);
        i32::try_from(days).ok().map(Value::Date)
    }

    /// The days since 1970 and the nanoseconds of the day, both in UTC where it has a zone.
    pub(crate) fn civil(self) -> Option<(i32, u64)> {
        self.told_ahead(0)?.shown()
    }

    /// The days since 1970 and the nanoseconds of the day that its own clock shows.
    pub(crate) fn shown(self) -> Option<(i32, u64)> {
        let days = i32::try_from(self.local.div_euclid(SECONDS_PER_DAY)).ok()?;
        Some((days, self.clock()?.nanos))
    }

    /// The moment when a clock `offset` seconds ahead of UTC shows what this one does.
    pub(crate) const fn on(self, offset: i32) -> Self {
        Self { offset, ..self }
    }

    /// The same moment on a clock `offset` seconds ahead of UTC.
    pub(crate) fn moved_to(self, offset: i32) -> Option<Self> {
        let local = self.utc()?.checked_add(i64::from(offset))?;
        Some(Self {
            local,
            offset,
            ..self
        })
    }

    /// The seconds that its clock is ahead of UTC.
    pub(crate) const fn offset(self) -> i32 {
        self.offset
    }

    /// The moment that has them, on a clock of UTC.
    pub(crate) fn at((days, nanos): (i32, u64)) -> Option<Self> {
        let seconds = i64::try_from(nanos.checked_div(NANOS_PER_SECOND)?).ok()?;
        Some(Self {
            local: i64::from(days)
                .checked_mul(SECONDS_PER_DAY)?
                .checked_add(seconds)?,
            nanos: u32::try_from(nanos.checked_rem(NANOS_PER_SECOND)?).ok()?,
            offset: 0,
        })
    }

    /// It as its own clock tells it, without the zone.
    pub(crate) const fn local(self) -> Value {
        Value::LocalDateTime(self.local, self.nanos)
    }

    /// It in UTC.
    pub(crate) fn instant(self) -> Option<Value> {
        self.utc().map(|utc| Value::DateTime(utc, self.nanos))
    }

    /// It with the zone of its clock.
    pub(crate) fn zoned(self) -> Option<Value> {
        let utc = self.utc()?;
        Some(Value::ZonedDateTime(utc, self.nanos, self.offset))
    }

    /// The moment when a clock `offset` seconds ahead of UTC shows what this one does, on a clock
    /// of UTC.
    pub(crate) fn told_ahead(self, offset: i64) -> Option<Self> {
        Some(Self {
            local: self.utc()?.checked_sub(offset)?,
            offset: 0,
            ..self
        })
    }

    /// The seconds since 1970 in UTC.
    pub(crate) fn utc(self) -> Option<i64> {
        self.local.checked_sub(i64::from(self.offset))
    }

    /// The nanoseconds since 1970 in UTC.
    pub(crate) fn elapsed(self) -> Option<i128> {
        let seconds = i128::from(self.utc()?).checked_mul(i128::from(NANOS_PER_SECOND))?;
        seconds.checked_add(i128::from(self.nanos))
    }

    /// The moment `months` and `nanos` later. Where the month that this leads to has no such day,
    /// it is the last one that it has.
    pub(crate) fn after(self, (months, nanos): (i32, i64)) -> Option<Self> {
        let day = i32::try_from(self.local.div_euclid(SECONDS_PER_DAY)).ok()?;
        let of_day = self.local.rem_euclid(SECONDS_PER_DAY);
        let second = i64::try_from(NANOS_PER_SECOND).ok()?;
        let nanos = i64::from(self.nanos).checked_add(nanos)?;
        let seconds = nanos.div_euclid(second);
        let local = i64::from(months_after(day, months)?)
            .checked_mul(SECONDS_PER_DAY)?
            .checked_add(of_day)?
            .checked_add(seconds)?;
        Some(Self {
            local,
            nanos: u32::try_from(nanos.rem_euclid(second)).ok()?,
            offset: self.offset,
        })
    }

    fn clock(self) -> Option<Clock> {
        let seconds = u64::try_from(self.local.rem_euclid(SECONDS_PER_DAY)).ok()?;
        let nanos = seconds
            .checked_mul(NANOS_PER_SECOND)?
            .checked_add(u64::from(self.nanos))?;
        Some(Clock {
            nanos,
            offset: self.offset,
        })
    }
}

/// `value`, a date or a time or both, with as many digits of a second as `target` keeps: the nearest
/// that has no more. `None` where that is too late to be told.
pub(crate) fn rounded(value: Value, target: &ValueType) -> Option<Value> {
    let (ValueType::LocalTime { precision, .. }
    | ValueType::ZonedTime { precision, .. }
    | ValueType::LocalDateTime { precision, .. }
    | ValueType::ZonedDateTime { precision, .. }) = target
    else {
        return Some(value);
    };
    let Some(dropped) = precision.and_then(|digits| 9_u32.checked_sub(u32::from(digits))) else {
        return Some(value);
    };
    let step = 10_u32.pow(dropped);
    Some(match value {
        Value::LocalTime(nanos) => Value::LocalTime(nearest_time(nanos, step)),
        Value::ZonedTime(nanos, offset) => Value::ZonedTime(nearest_time(nanos, step), offset),
        Value::LocalDateTime(seconds, nanos) => {
            let (seconds, nanos) = nearest_moment((seconds, nanos), step)?;
            Value::LocalDateTime(seconds, nanos)
        }
        Value::ZonedDateTime(seconds, nanos, offset) => {
            let (seconds, nanos) = nearest_moment((seconds, nanos), step)?;
            Value::ZonedDateTime(seconds, nanos, offset)
        }
        value => value,
    })
}

/// The multiple of `step` nearest to `nanos`, those since midnight, on the same day.
fn nearest_time(nanos: u64, step: u32) -> u64 {
    let step = u64::from(step);
    let down = nanos - nanos % step;
    let up = down + step;
    if nanos - down < up - nanos || i64::try_from(up).is_ok_and(|up| up >= NANOS_PER_DAY) {
        down
    } else {
        up
    }
}

/// 2000-01-01 in seconds since 1970, from which PostgreSQL counts.
const MILLENNIUM: i64 = 946_684_800;

/// The multiple of `step` nanoseconds nearest to `nanos` after `seconds`: of two that are as near,
/// the one further from 2000, as in PostgreSQL.
fn nearest_moment((seconds, nanos): (i64, u32), step: u32) -> Option<(i64, u32)> {
    let half = step / 2;
    let half = if seconds < MILLENNIUM {
        half.saturating_sub(1)
    } else {
        half
    };
    let nanos = (nanos + half) / step * step;
    if nanos < 1_000_000_000 {
        Some((seconds, nanos))
    } else {
        Some((seconds.checked_add(1)?, 0))
    }
}

/// A time of day: the nanoseconds since midnight, and the seconds that its clock is ahead of UTC.
#[derive(Clone, Copy)]
pub(crate) struct Clock {
    nanos: u64,
    offset: i32,
}

impl Clock {
    /// The time of day that `value` is or has. That of a date alone would be made up.
    pub(crate) fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Time(nanos) | Value::LocalTime(nanos) => Some(Self {
                nanos: *nanos,
                offset: 0,
            }),
            Value::ZonedTime(nanos, offset) => Some(Self {
                nanos: *nanos,
                offset: *offset,
            }),
            Value::Date(_) => None,
            value => Moment::of(value)?.clock(),
        }
    }

    /// The nanoseconds since midnight.
    pub(crate) const fn nanos(self) -> u64 {
        self.nanos
    }

    /// The seconds that it is ahead of UTC.
    pub(crate) const fn offset(self) -> i32 {
        self.offset
    }

    /// It as the type that says nothing of a zone has it.
    pub(crate) const fn time(self) -> Value {
        Value::Time(self.nanos)
    }

    /// It without its zone.
    pub(crate) const fn local(self) -> Value {
        Value::LocalTime(self.nanos)
    }

    /// It with the zone of its clock.
    pub(crate) const fn zoned(self) -> Value {
        Value::ZonedTime(self.nanos, self.offset)
    }

    /// The same time on a clock that is `ahead` seconds ahead of UTC.
    pub(crate) fn told(self, ahead: i32) -> Option<Self> {
        let day = i128::from(NANOS_PER_DAY);
        let ahead_of_utc = i128::from(ahead).checked_mul(i128::from(NANOS_PER_SECOND))?;
        let nanos = self.elapsed()?.checked_add(ahead_of_utc)?;
        Some(Self {
            nanos: u64::try_from(nanos.rem_euclid(day)).ok()?,
            offset: ahead,
        })
    }

    /// The nanoseconds since midnight in UTC.
    fn elapsed(self) -> Option<i128> {
        let offset = i128::from(self.offset).checked_mul(i128::from(NANOS_PER_SECOND))?;
        i128::from(self.nanos).checked_sub(offset)
    }

    /// What it shows `nanos` later, on whichever day that is.
    fn after(self, nanos: i64) -> Option<Self> {
        let day = i128::from(NANOS_PER_DAY);
        let nanos = i128::from(self.nanos).checked_add(i128::from(nanos))?;
        Some(Self {
            nanos: u64::try_from(nanos.rem_euclid(day)).ok()?,
            offset: self.offset,
        })
    }
}

/// The day `months` after `day`, both counted since 1970, or the last of its month.
fn months_after(day: i32, months: i32) -> Option<i32> {
    if months == 0 {
        return Some(day);
    }
    let (year, month, of_month) = days_to_ymd(day);
    let month = i32::try_from(month).ok()?.checked_sub(1)?;
    let total = year
        .checked_mul(12)?
        .checked_add(month)?
        .checked_add(months)?;
    let (year, month) = (total.div_euclid(12), total.rem_euclid(12));
    let month = u32::try_from(month).ok()?.checked_add(1)?;
    ymd_to_days(year, month, of_month.min(days_in_month(year, month)))
}

/// Whether `value` is a date, a time or a duration.
pub(crate) const fn is_temporal(value: &Value) -> bool {
    matches!(
        value,
        Value::Date(_)
            | Value::Time(_)
            | Value::LocalTime(_)
            | Value::ZonedTime(..)
            | Value::DateTime(..)
            | Value::LocalDateTime(..)
            | Value::ZonedDateTime(..)
            | Value::Duration(..)
    )
}

/// Whether `value` is a time with a zone.
pub(crate) const fn has_zone(value: &Value) -> bool {
    matches!(
        value,
        Value::ZonedTime(..) | Value::ZonedDateTime(..) | Value::DateTime(..)
    )
}

/// `left op right` where one of them [is temporal](is_temporal).
///
/// A duration is added to a date or a time, or taken from it, and the result is of the same type:
/// that of a date is the date that this leads to, and that of a time of day goes round the clock,
/// for which months are nothing. Between two dates or times is a duration of no months. Durations
/// add up part by part, and one times a number has the part of a month that is left over as so
/// much of 30 days.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for two that do not go together, and
/// [`ExprEvaluationError::Beyond`] for a result that is too far away or too long.
pub(crate) fn combined(
    left: &Value,
    op: BinaryOp,
    right: &Value,
) -> Result<Value, ExprEvaluationError> {
    match (left, op, right) {
        (Value::Duration(months, nanos), BinaryOp::Add, Value::Duration(more, longer)) => {
            sum((*months, *nanos), (*more, *longer))
        }
        (Value::Duration(months, nanos), BinaryOp::Sub, Value::Duration(more, longer)) => {
            sum((*months, *nanos), negated((*more, *longer))?)
        }
        (when, BinaryOp::Add, Value::Duration(months, nanos))
        | (Value::Duration(months, nanos), BinaryOp::Add, when) => later(when, (*months, *nanos)),
        (when, BinaryOp::Sub, Value::Duration(months, nanos)) => {
            later(when, negated((*months, *nanos))?)
        }
        (Value::Duration(months, nanos), BinaryOp::Mul, number)
        | (number, BinaryOp::Mul, Value::Duration(months, nanos)) => {
            scaled((*months, *nanos), ratio(number)?)
        }
        (Value::Duration(months, nanos), BinaryOp::Div, number) => {
            let (over, under) = ratio(number)?;
            if over == 0 {
                return Err(ExprEvaluationError::DivisionByZero);
            }
            scaled((*months, *nanos), (under, over))
        }
        (end, BinaryOp::Sub, start) => between(start, end),
        _ => Err(ExprEvaluationError::InvalidValue),
    }
}

/// That a duration is too long to be one.
pub(crate) fn too_long() -> ExprEvaluationError {
    ExprEvaluationError::Beyond(Beyond::of(Kind::of(&Value::Duration(0, 0))))
}

/// The duration of `months` and `nanos` the other way.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::Beyond`] when there is none.
pub(crate) fn negated((months, nanos): (i32, i64)) -> Result<(i32, i64), ExprEvaluationError> {
    let negated = months.checked_neg().zip(nanos.checked_neg());
    negated.ok_or_else(too_long)
}

fn sum(
    (months, nanos): (i32, i64),
    (more, longer): (i32, i64),
) -> Result<Value, ExprEvaluationError> {
    let sum = months.checked_add(more).zip(nanos.checked_add(longer));
    sum.map(|(months, nanos)| Value::Duration(months, nanos))
        .ok_or_else(too_long)
}

/// `value`, a date or a time, `months` and `nanos` later.
fn later(value: &Value, (months, nanos): (i32, i64)) -> Result<Value, ExprEvaluationError> {
    let moment = || Moment::of(value)?.after((months, nanos));
    let clock = || Clock::of(value)?.after(nanos);
    let later = match value {
        Value::Date(_) => moment().and_then(Moment::date),
        Value::LocalDateTime(..) => moment().map(Moment::local),
        Value::DateTime(..) => moment().and_then(Moment::instant),
        Value::ZonedDateTime(..) => moment().and_then(Moment::zoned),
        Value::Time(_) => clock().map(Clock::time),
        Value::LocalTime(_) => clock().map(Clock::local),
        Value::ZonedTime(..) => clock().map(Clock::zoned),
        _ => return Err(ExprEvaluationError::InvalidValue),
    };
    later.ok_or_else(|| ExprEvaluationError::Beyond(Beyond::of(Kind::of(value))))
}

/// How long `end` is after `start`, both with a date or both without.
fn between(start: &Value, end: &Value) -> Result<Value, ExprEvaluationError> {
    let ends = match (Moment::of(start), Moment::of(end)) {
        (Some(start), Some(end)) => start.elapsed().zip(end.elapsed()),
        (None, None) => {
            let clocks = Clock::of(start).zip(Clock::of(end));
            let (start, end) = clocks.ok_or(ExprEvaluationError::InvalidValue)?;
            start.elapsed().zip(end.elapsed())
        }
        _ => return Err(ExprEvaluationError::InvalidValue),
    };
    ends.and_then(|(start, end)| i64::try_from(end.checked_sub(start)?).ok())
        .map(|nanos| Value::Duration(0, nanos))
        .ok_or_else(too_long)
}

/// Two integers of which `number` is the one over the other, the second above zero.
pub(crate) fn ratio(number: &Value) -> Result<(i128, i128), ExprEvaluationError> {
    /// A number whose bits after the point are as many as a double has in all.
    const UNIT: f64 = 9_007_199_254_740_992.0;
    if !number.is_numeric() {
        return Err(ExprEvaluationError::InvalidValue);
    }
    if let Some(whole) = number.as_i128() {
        return Ok((whole, 1));
    }
    let number = number.as_f64().ok_or(ExprEvaluationError::InvalidValue)?;
    let whole = |number| numeric_to_i128(&Value::Float64(number));
    if number.fract() == 0.0 {
        return Ok((whole(number)?, 1));
    }
    Ok((whole(number * UNIT)?, whole(UNIT)?))
}

/// The duration of `months` and `nanos` times `over`, divided by `under`.
fn scaled(
    (months, nanos): (i32, i64),
    (over, under): (i128, i128),
) -> Result<Value, ExprEvaluationError> {
    let scaled = || {
        let months = i128::from(months).checked_mul(over)?;
        let left = months.checked_rem(under)?;
        let days = left.checked_mul(DAYS_PER_MONTH)?;
        let nanos = i128::from(nanos)
            .checked_mul(over)?
            .checked_add(days.checked_mul(i128::from(NANOS_PER_DAY))?)?;
        // To the nearest, half away from zero.
        let twice = nanos.checked_mul(2)?.checked_div(under)?;
        let nanos = twice.checked_add(twice.signum())?.checked_div(2)?;
        Some(Value::Duration(
            i32::try_from(months.checked_div(under)?).ok()?,
            i64::try_from(nanos).ok()?,
        ))
    };
    scaled().ok_or_else(too_long)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::eval_cast_expr;
    use crate::scalar::{eval_binary_expr, eval_unary_expr};
    use crate::wrong::said;
    use leaph_gql::ast::UnaryOp;
    use leaph_gql::parser::parse_value_type;

    const HOUR: i64 = 3_600_000_000_000;

    /// The value that `spelt`, a type and a text, is.
    fn value(spelt: &str) -> Value {
        let (name, text) = spelt.split_once(": ").expect("a type");
        if name == "DURATION" {
            let (months, nanos) = leaph_gql::value::temporal::parse_duration(text).expect("one");
            return Value::Duration(months, nanos);
        }
        let target = parse_value_type(name).expect("a type");
        eval_cast_expr(Value::Text(text.to_owned()), &target).expect(spelt)
    }

    fn computed(left: &str, op: BinaryOp, right: &str) -> Result<Value, ExprEvaluationError> {
        eval_binary_expr(value(left), op, value(right))
    }

    /// The answers are those of PostgreSQL 18, but for a time of day, which has no 24:00:00.
    #[test]
    fn a_time_has_as_many_digits_of_a_second_as_its_type() {
        for (target, spelt, kept) in [
            (
                "LOCAL DATETIME(3)",
                "2026-01-02T03:04:05.6785",
                "2026-01-02T03:04:05.679",
            ),
            (
                "LOCAL DATETIME(3)",
                "2026-01-02T03:04:05.6784",
                "2026-01-02T03:04:05.678",
            ),
            (
                "LOCAL DATETIME(3)",
                "2025-12-31T23:59:59.9995",
                "2026-01-01T00:00:00",
            ),
            (
                "LOCAL DATETIME(0)",
                "2026-01-02T03:04:05.5",
                "2026-01-02T03:04:06",
            ),
            (
                "LOCAL DATETIME(9)",
                "1969-01-02T03:04:05.000000001",
                "1969-01-02T03:04:05.000000001",
            ),
            (
                "LOCAL DATETIME(3)",
                "1969-12-31T23:59:59.9995",
                "1969-12-31T23:59:59.999",
            ),
            (
                "LOCAL DATETIME(3)",
                "1969-12-31T23:59:59.9996",
                "1970-01-01T00:00:00",
            ),
            (
                "LOCAL DATETIME(0)",
                "1999-12-31T23:59:59.5",
                "1999-12-31T23:59:59",
            ),
            (
                "LOCAL DATETIME(0)",
                "2000-01-01T00:00:00.5",
                "2000-01-01T00:00:01",
            ),
            (
                "ZONED DATETIME(1)",
                "2026-01-02T03:04:05.55+09:00",
                "2026-01-02T03:04:05.6+09:00",
            ),
            ("LOCAL TIME(1)", "10:20:30.55", "10:20:30.6"),
            ("LOCAL TIME(1)", "10:20:30.549", "10:20:30.5"),
            ("LOCAL TIME(3)", "23:59:59.9999", "23:59:59.999"),
            ("ZONED TIME(3)", "23:59:59.9994+02:00", "23:59:59.999+02:00"),
        ] {
            let any = target.split_once('(').expect("digits").0;
            let read = value(&format!("{any}: {spelt}"));
            let wanted = value(&format!("{any}: {kept}"));
            assert_eq!(value(&format!("{target}: {spelt}")), wanted, "{spelt}");
            // The same is kept of a value, and where a column is declared so.
            let target = parse_value_type(target).expect("a type");
            assert_eq!(eval_cast_expr(read.clone(), &target).as_ref(), Ok(&wanted));
            assert_eq!(crate::store::store(read, &target), Ok(wanted), "{spelt}");
        }
        let last = Value::LocalDateTime(i64::MAX, 999_999_999);
        let target = parse_value_type("LOCAL DATETIME(0)").expect("a type");
        assert_eq!(rounded(last, &target), None);
        assert_eq!(
            rounded(Value::Date(1), &ValueType::Date),
            Some(Value::Date(1))
        );
    }

    #[test]
    fn a_duration_leads_to_another_date_or_time() {
        for (start, duration, end) in [
            ("DATE: 2026-01-31", "P1M", "DATE: 2026-02-28"),
            ("DATE: 2024-01-31", "P1M", "DATE: 2024-02-29"),
            ("DATE: 2026-01-31", "P11M", "DATE: 2026-12-31"),
            ("DATE: 2026-01-31", "P1Y1M1D", "DATE: 2027-03-01"),
            ("DATE: 2026-01-31", "PT23H", "DATE: 2026-01-31"),
            ("DATE: 2026-01-31", "PT25H", "DATE: 2026-02-01"),
            (
                "LOCAL DATETIME: 2025-12-31T23:59:59.5",
                "PT0.5S",
                "LOCAL DATETIME: 2026-01-01T00:00:00",
            ),
            (
                "LOCAL DATETIME: 1969-12-31T12:00:00",
                "P1M",
                "LOCAL DATETIME: 1970-01-31T12:00:00",
            ),
            (
                "ZONED DATETIME: 2026-01-31T23:00:00+09:00",
                "P1M",
                "ZONED DATETIME: 2026-02-28T23:00:00+09:00",
            ),
            ("LOCAL TIME: 23:30:00", "P1MT1H", "LOCAL TIME: 00:30:00"),
            (
                "ZONED TIME: 23:30:00+01:00",
                "PT1H",
                "ZONED TIME: 00:30:00+01:00",
            ),
        ] {
            let duration = format!("DURATION: {duration}");
            let end = Ok(value(end));
            assert_eq!(computed(start, BinaryOp::Add, &duration), end, "{start}");
            assert_eq!(computed(&duration, BinaryOp::Add, start), end, "{start}");
        }
        assert_eq!(
            later(&Value::DateTime(5, 1), (0, -2)),
            Ok(Value::DateTime(4, 999_999_999))
        );
        assert_eq!(
            later(&Value::Time(1), (7, -2)),
            Ok(Value::Time(86_399_999_999_999))
        );
    }

    #[test]
    fn what_is_too_far_away_is_told_by_its_kind() {
        let long = Value::Duration(i32::MAX, 0);
        for (left, op, right, said) in [
            (
                long.clone(),
                BinaryOp::Add,
                long.clone(),
                "interval out of range",
            ),
            (
                long.clone(),
                BinaryOp::Mul,
                Value::Int64(2),
                "interval out of range",
            ),
            (
                Value::Date(i32::MAX),
                BinaryOp::Add,
                long.clone(),
                "date out of range",
            ),
            (
                Value::LocalDateTime(i64::MAX, 0),
                BinaryOp::Add,
                long,
                "timestamp out of range",
            ),
        ] {
            let why = combined(&left, op, &right).expect_err("no value");
            assert_eq!(why.to_string(), said);
            let is_time = matches!(why, ExprEvaluationError::Beyond(why) if why.is_time());
            assert!(is_time, "{said}");
        }
    }

    #[test]
    fn a_duration_is_taken_from_a_date_or_time() {
        for (end, duration, start) in [
            ("DATE: 2026-03-31", "P1M", "DATE: 2026-02-28"),
            ("DATE: 2026-01-15", "P1M", "DATE: 2025-12-15"),
            ("DATE: 2026-01-15", "PT1H", "DATE: 2026-01-14"),
            ("LOCAL TIME: 00:30:00", "PT1H", "LOCAL TIME: 23:30:00"),
        ] {
            let duration = format!("DURATION: {duration}");
            let found = computed(end, BinaryOp::Sub, &duration);
            assert_eq!(found, Ok(value(start)), "{end}");
        }
    }

    #[test]
    fn between_two_dates_or_times_is_a_duration() {
        for (end, start, nanos) in [
            ("DATE: 2026-03-01", "DATE: 2026-02-28", 24 * HOUR),
            (
                "DATE: 2026-02-28",
                "LOCAL DATETIME: 2026-02-28T01:00:00",
                -HOUR,
            ),
            (
                "ZONED DATETIME: 2026-01-01T09:00:00+09:00",
                "ZONED DATETIME: 2026-01-01T01:00:00+00:00",
                -HOUR,
            ),
            (
                "LOCAL TIME: 01:00:00.000000001",
                "LOCAL TIME: 02:00:00",
                1 - HOUR,
            ),
            (
                "ZONED TIME: 09:00:00+09:00",
                "ZONED TIME: 01:00:00+00:00",
                -HOUR,
            ),
        ] {
            let found = computed(end, BinaryOp::Sub, start);
            assert_eq!(found, Ok(Value::Duration(0, nanos)), "{end} - {start}");
        }
    }

    #[test]
    fn durations_add_up_and_are_scaled() {
        let long = |months, nanos| Value::Duration(months, nanos);
        let binary = |left: &Value, op, right: Value| eval_binary_expr(left.clone(), op, right);
        let one = long(2, 3);
        assert_eq!(binary(&one, BinaryOp::Add, long(1, -5)), Ok(long(3, -2)));
        assert_eq!(binary(&one, BinaryOp::Sub, long(1, -5)), Ok(long(1, 8)));
        assert_eq!(
            binary(&one, BinaryOp::Mul, Value::Int8(-2)),
            Ok(long(-4, -6))
        );
        assert_eq!(
            binary(&Value::Int8(2), BinaryOp::Mul, one.clone()),
            Ok(long(4, 6))
        );
        // A month and a half is one and 15 days, and what is left of a nanosecond goes up.
        let half = Ok(long(1, 15 * 24 * HOUR + 2));
        let three = long(3, 3);
        assert_eq!(binary(&three, BinaryOp::Div, Value::Int64(2)), half);
        assert_eq!(binary(&three, BinaryOp::Mul, Value::Float64(0.5)), half);
        assert_eq!(binary(&three, BinaryOp::Div, Value::Float64(2.0)), half);
        let third = Value::Float64(1.0 / 3.0);
        assert_eq!(
            binary(&long(0, HOUR), BinaryOp::Mul, third),
            Ok(long(0, HOUR / 3))
        );
        let less = binary(&long(0, -3), BinaryOp::Div, Value::Int64(2));
        assert_eq!(less, Ok(long(0, -2)));
        for zero in [Value::Int64(0), Value::Float64(0.0)] {
            let none = binary(&one, BinaryOp::Div, zero);
            assert_eq!(none, Err(ExprEvaluationError::DivisionByZero));
        }
        assert_eq!(eval_unary_expr(UnaryOp::Neg, one.clone()), Ok(long(-2, -3)));
        assert_eq!(eval_unary_expr(UnaryOp::Pos, one.clone()), Ok(one));
    }

    #[test]
    fn what_does_not_go_together_or_goes_too_far_is_refused() {
        let (day, hour) = ("DATE: 2026-01-01", "DURATION: PT1H");
        for (left, op, right) in [
            (day, BinaryOp::Add, day),
            (day, BinaryOp::Mul, hour),
            (hour, BinaryOp::Sub, day),
            (hour, BinaryOp::Mul, hour),
            (day, BinaryOp::Div, hour),
            (day, BinaryOp::Sub, "LOCAL TIME: 01:00:00"),
            (day, BinaryOp::Sub, "INT64: 1"),
            ("INT64: 1", BinaryOp::Add, hour),
            ("INT64: 1", BinaryOp::Div, hour),
        ] {
            let found = computed(left, op, right);
            let refused = said(found);
            assert!(
                refused.starts_with("operator does not exist: "),
                "{refused}"
            );
        }
        let far = Value::Duration(i32::MAX, i64::MAX);
        for (left, op, right) in [
            (far.clone(), BinaryOp::Add, Value::Duration(1, 0)),
            (far.clone(), BinaryOp::Add, Value::Duration(0, 1)),
            (far.clone(), BinaryOp::Mul, Value::Int64(2)),
            (Value::Date(i32::MAX), BinaryOp::Add, far.clone()),
            (
                Value::DateTime(i64::MAX, 0),
                BinaryOp::Sub,
                Value::DateTime(0, 0),
            ),
            (far, BinaryOp::Sub, Value::Duration(i32::MIN, 0)),
        ] {
            let found = eval_binary_expr(left.clone(), op, right);
            assert!(said(found).ends_with(" out of range"), "{left}");
        }
    }
}
