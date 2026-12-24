//! `CAST`: a value as another type says it.
//!
//! It goes further than [`store`]: digits, letters and halves of a date and time that the target
//! has no room for are dropped, and a value of any type but a collection has a text.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "every kind of value or type that a rule does not name is left to the store assignment"
)]

use leaph_gql::Value;
use leaph_gql::ast::ValueType;

use crate::scalar::{ExprEvaluationError, convert_number};
use crate::store::{NotStored, store};

const SECONDS_PER_DAY: i64 = 86_400;
const NANOS_PER_SECOND: u64 = 1_000_000_000;

/// `CAST(value AS target)`.
///
/// A text is cut to the length of its type, and a number is rounded or cut to the digits of its
/// type. A date and time gives its date or its time of day, a date gives its midnight, and what
/// has no zone is of UTC where one is wanted. The elements of a list are cast one by one.
/// Everything else is as [`store`] has it.
///
/// # Errors
///
/// Returns the [`ExprEvaluationError`] that names what the operand or the result violates.
pub fn eval_cast_expr(value: Value, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    match (value, target) {
        (Value::Null, _) => Ok(Value::Null),
        (value, ValueType::NotNull(target)) => eval_cast_expr(value, target),
        (
            value,
            ValueType::String {
                max_length: most, ..
            }
            | ValueType::Varchar {
                max_length: most, ..
            },
        ) => text(&value, *most),
        (value, ValueType::Char { length, .. }) => text(&value, Some(length.unwrap_or(1))),
        (Value::List(all), ValueType::List { element_type, .. }) => {
            let all = all
                .into_iter()
                .map(|value| eval_cast_expr(value, element_type));
            let all = all.collect::<Result<_, _>>().map(Value::List)?;
            store(all, target).map_err(refused)
        }
        (value, target) if value.is_numeric() && !is_open(target) => convert_number(value, target),
        (value, target) => match instant(&value, target) {
            Some(value) => Ok(value),
            None => store(value, target).map_err(refused),
        },
    }
}

/// Whether `target` says more than one type.
fn is_open(target: &ValueType) -> bool {
    matches!(
        target,
        ValueType::Any
            | ValueType::AnyValue
            | ValueType::AnyPropertyValue
            | ValueType::ClosedDynamicUnion(_)
    )
}

fn refused(why: NotStored) -> ExprEvaluationError {
    match why {
        NotStored::OutOfRange => ExprEvaluationError::NumericOverflow,
        NotStored::Null | NotStored::Mistyped | NotStored::TooLong => {
            ExprEvaluationError::InvalidValue
        }
    }
}

/// The first `most` characters of what `value` is as a text.
fn text(value: &Value, most: Option<u64>) -> Result<Value, ExprEvaluationError> {
    let whole = match value {
        Value::Null
        | Value::Bytes(_)
        | Value::List(_)
        | Value::Path(_)
        | Value::Record(_)
        | Value::Extension(_) => return Err(ExprEvaluationError::InvalidValue),
        value => value.to_string(),
    };
    let most = most.map_or(usize::MAX, |most| {
        usize::try_from(most).unwrap_or(usize::MAX)
    });
    Ok(Value::Text(whole.chars().take(most).collect()))
}

/// A date and time: the seconds since 1970 and the nanoseconds of the clock where it was told, and
/// the seconds that this clock is ahead of UTC.
#[derive(Clone, Copy)]
struct Moment {
    local: i64,
    nanos: u32,
    offset: i32,
}

impl Moment {
    /// The moment that `value` is, if it has a date.
    fn of(value: &Value) -> Option<Self> {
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

    fn date(self) -> Option<Value> {
        let days = self.local.div_euclid(SECONDS_PER_DAY);
        i32::try_from(days).ok().map(Value::Date)
    }

    fn utc(self) -> Option<i64> {
        self.local.checked_sub(i64::from(self.offset))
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

/// A time of day: the nanoseconds since midnight, and the seconds that its clock is ahead of UTC.
#[derive(Clone, Copy)]
struct Clock {
    nanos: u64,
    offset: i32,
}

impl Clock {
    /// The time of day that `value` is or has. That of a date alone would be made up.
    fn of(value: &Value) -> Option<Self> {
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
}

/// `value`, a date or a time or both, as `target`, another type of them that it can give.
fn instant(value: &Value, target: &ValueType) -> Option<Value> {
    match target {
        ValueType::Date => Moment::of(value)?.date(),
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => {
            Moment::of(value).map(|moment| Value::LocalDateTime(moment.local, moment.nanos))
        }
        ValueType::DateTime => {
            let moment = Moment::of(value)?;
            Some(Value::DateTime(moment.utc()?, moment.nanos))
        }
        ValueType::ZonedDateTime { .. } => {
            let moment = Moment::of(value)?;
            let utc = moment.utc()?;
            Some(Value::ZonedDateTime(utc, moment.nanos, moment.offset))
        }
        ValueType::Time => Clock::of(value).map(|clock| Value::Time(clock.nanos)),
        ValueType::LocalTime { .. } => Clock::of(value).map(|clock| Value::LocalTime(clock.nanos)),
        ValueType::ZonedTime { .. } => {
            Clock::of(value).map(|clock| Value::ZonedTime(clock.nanos, clock.offset))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::parser::parse_value_type;

    fn cast(value: Value, target: &str) -> Result<Value, ExprEvaluationError> {
        eval_cast_expr(value, &parse_value_type(target).expect("a type"))
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn a_text_becomes_the_value_that_it_spells() {
        let date = cast(text("2020-01-02"), "DATE");
        assert_eq!(date, Ok(Value::Date(18_263)));
        assert_eq!(cast(text(" 5 "), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(cast(text("t"), "BOOL"), Ok(Value::Bool(true)));
        assert_eq!(cast(text("1.5"), "FLOAT64"), Ok(Value::Float64(1.5)));
        assert_eq!(
            cast(text("five"), "INT32"),
            Err(ExprEvaluationError::InvalidValue)
        );
        assert_eq!(
            cast(text("300"), "UINT8"),
            Err(ExprEvaluationError::NumericOverflow)
        );
        assert_eq!(cast(Value::Null, "DATE NOT NULL"), Ok(Value::Null));
        assert_eq!(cast(text("7"), "INT32 NOT NULL"), Ok(Value::Int32(7)));
    }

    #[test]
    fn a_value_becomes_the_text_that_shows_it() {
        for (value, shown) in [
            (Value::Bool(true), "true"),
            (Value::Int64(-5), "-5"),
            (Value::Date(0), "1970-01-01"),
            (Value::LocalDateTime(1, 0), "1970-01-01T00:00:01"),
            (Value::DateTime(1, 0), "1970-01-01T00:00:01Z"),
            (
                Value::ZonedDateTime(1, 0, 32_400),
                "1970-01-01T09:00:01+09:00",
            ),
            (text("as it is"), "as it is"),
        ] {
            assert_eq!(cast(value, "STRING"), Ok(text(shown)));
        }
        for value in [Value::Bytes(vec![1]), Value::List(Vec::new())] {
            assert_eq!(
                cast(value, "STRING"),
                Err(ExprEvaluationError::InvalidValue)
            );
        }
    }

    #[test]
    fn a_text_is_cut_to_the_length_of_its_type() {
        assert_eq!(cast(text("日本語です"), "VARCHAR(3)"), Ok(text("日本語")));
        assert_eq!(cast(text("ab"), "VARCHAR(3)"), Ok(text("ab")));
        assert_eq!(cast(Value::Int64(1234), "STRING(2)"), Ok(text("12")));
        assert_eq!(cast(text("yes"), "CHAR"), Ok(text("y")));
    }

    #[test]
    fn a_date_and_time_gives_its_halves() {
        // 1970-01-01T23:00:01.000000002Z, told an hour and a half ahead.
        let zoned = Value::ZonedDateTime(82_801, 2, 5400);
        let nanos = 1_801_000_000_002;
        for (target, given) in [
            ("DATE", Value::Date(1)),
            ("LOCAL DATETIME", Value::LocalDateTime(88_201, 2)),
            ("ZONED DATETIME", zoned.clone()),
            ("LOCAL TIME", Value::LocalTime(nanos)),
            ("ZONED TIME", Value::ZonedTime(nanos, 5400)),
        ] {
            assert_eq!(cast(zoned.clone(), target), Ok(given), "{target}");
        }
        let before = Value::LocalDateTime(-1, 0);
        assert_eq!(cast(before.clone(), "DATE"), Ok(Value::Date(-1)));
        assert_eq!(
            cast(before, "ZONED DATETIME"),
            Ok(Value::ZonedDateTime(-1, 0, 0))
        );
        assert_eq!(
            instant(&zoned, &ValueType::DateTime),
            Some(Value::DateTime(82_801, 2))
        );
        assert_eq!(instant(&zoned, &ValueType::Time), Some(Value::Time(nanos)));
    }

    #[test]
    fn a_half_gives_no_more_than_it_has() {
        assert_eq!(
            cast(Value::Date(2), "LOCAL DATETIME"),
            Ok(Value::LocalDateTime(172_800, 0))
        );
        assert_eq!(
            cast(Value::LocalTime(5), "ZONED TIME"),
            Ok(Value::ZonedTime(5, 0))
        );
        assert_eq!(
            cast(Value::ZonedTime(5, 60), "LOCAL TIME"),
            Ok(Value::LocalTime(5))
        );
        for (value, target) in [
            (Value::Date(2), "LOCAL TIME"),
            (Value::LocalTime(5), "DATE"),
            (Value::LocalTime(5), "LOCAL DATETIME"),
            (Value::Bool(true), "DATE"),
        ] {
            assert_eq!(
                cast(value, target),
                Err(ExprEvaluationError::InvalidValue),
                "{target}"
            );
        }
    }

    #[test]
    fn a_list_is_cast_element_by_element() {
        let spelt = Value::List(vec![text("1"), Value::Null]);
        assert_eq!(
            cast(spelt.clone(), "LIST<INT32>"),
            Ok(Value::List(vec![Value::Int32(1), Value::Null]))
        );
        assert_eq!(
            cast(spelt, "LIST<DATE>"),
            Err(ExprEvaluationError::InvalidValue)
        );
    }

    #[test]
    fn a_number_is_cut_or_kept_as_the_target_has_it() {
        assert_eq!(cast(Value::Float64(5.9), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(cast(Value::Int64(5), "STRING | INT64"), Ok(Value::Int64(5)));
        assert_eq!(
            cast(Value::Int64(5), "DATE"),
            Err(ExprEvaluationError::UnsupportedNumericConversion)
        );
    }
}
