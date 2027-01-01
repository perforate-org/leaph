//! Dates, times and durations as GQL writes and makes them: `DATE '2026-01-02'`,
//! `DATE({year: 2026, month: 1, day: 2})`, `DURATION_BETWEEN(…)`.

use std::fmt::Write as _;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, DurationQualifier, Expr, ExprKind, Keyword, ValueType};
use leaph_gql::postgres::PostgresFunction;

use crate::cast::eval_cast_expr;
use crate::postgres::eval_postgres_function;
use crate::scalar::ExprEvaluationError;
use crate::temporal::combined;

const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// The fields of a date that a record may have, and how many digits each is written with.
const DATE: [(&str, usize); 3] = [("year", 4), ("month", 2), ("day", 2)];

/// The fields of a time of day but for the parts of a second.
const TIME: [(&str, usize); 3] = [("hour", 2), ("minute", 2), ("second", 2)];

/// The parts of a second, and how many nanoseconds each is of.
const PARTS: [(&str, i64); 3] = [
    ("millisecond", 1_000_000),
    ("microsecond", 1_000),
    ("nanosecond", 1),
];

/// The fields of a duration that are months, and how many.
const MONTHS: [(&str, i64); 3] = [("years", 12), ("quarters", 3), ("months", 1)];

/// Those that are so many nanoseconds.
const SPANS: [(&str, i64); 8] = [
    ("weeks", 604_800_000_000_000),
    ("days", 86_400_000_000_000),
    ("hours", 3_600_000_000_000),
    ("minutes", 60_000_000_000),
    ("seconds", 1_000_000_000),
    ("milliseconds", 1_000_000),
    ("microseconds", 1_000),
    ("nanoseconds", 1),
];

/// What a literal or a function of a date, a time or a duration makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Constructor {
    /// `DATE`
    Date,
    /// `TIME`, whose zone is as its text has one or not.
    Time,
    /// `LOCAL_TIME`
    LocalTime,
    /// `ZONED_TIME`
    ZonedTime,
    /// `DATETIME` and `TIMESTAMP`, whose zone is as their text has one or not.
    Datetime,
    /// `LOCAL_DATETIME`
    LocalDatetime,
    /// `ZONED_DATETIME`
    ZonedDatetime,
    /// `DURATION`
    Duration,
}

impl Constructor {
    /// What `kind` makes, and of what, if it is one of these. Of nothing it makes what it is now.
    #[must_use]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "no other expression makes one of these"
    )]
    pub fn of(kind: &ExprKind) -> Option<(Self, &[Expr])> {
        Some(match kind {
            ExprKind::DateLiteral(of) | ExprKind::DateFunction(of) => (Self::Date, of),
            ExprKind::TimeLiteral(of) | ExprKind::TimeFunction(of) => (Self::Time, of),
            ExprKind::LocalTimeFunction(of) => (Self::LocalTime, of),
            ExprKind::ZonedTimeFunction(of) => (Self::ZonedTime, of),
            ExprKind::DatetimeLiteral(of) | ExprKind::TimestampLiteral(of) => (Self::Datetime, of),
            ExprKind::LocalDatetimeFunction(of) => (Self::LocalDatetime, of),
            ExprKind::ZonedDatetimeFunction(of) => (Self::ZonedDatetime, of),
            ExprKind::DurationLiteral(of) | ExprKind::DurationFunction(of) => (Self::Duration, of),
            _ => return None,
        })
    }

    /// What it is called in a query.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Date => "DATE",
            Self::Time => "TIME",
            Self::LocalTime => "LOCAL_TIME",
            Self::ZonedTime => "ZONED_TIME",
            Self::Datetime => "DATETIME",
            Self::LocalDatetime => "LOCAL_DATETIME",
            Self::ZonedDatetime => "ZONED_DATETIME",
            Self::Duration => "DURATION",
        }
    }

    /// What says the same as it does of nothing, which is what it is now. There is no duration now.
    #[must_use]
    pub const fn now(self) -> Option<ExprKind> {
        Some(match self {
            Self::Date => ExprKind::CurrentDate,
            Self::Time | Self::ZonedTime => ExprKind::CurrentTime,
            Self::LocalTime => ExprKind::CurrentLocalTime,
            Self::Datetime | Self::ZonedDatetime => ExprKind::CurrentTimestamp,
            Self::LocalDatetime => ExprKind::CurrentLocalTimestamp,
            Self::Duration => return None,
        })
    }

    /// What it makes of `value`: a text, a record of its fields, or another date or time that has
    /// what it is to have. A field that a record leaves out is the least that it may be, but a year
    /// must be there. `NULL` of `NULL`.
    ///
    /// # Errors
    ///
    /// Returns the [`ExprEvaluationError`] that says why there is none.
    pub fn make(self, value: Value) -> Result<Value, ExprEvaluationError> {
        let value = if let Value::Record(fields) = value {
            if self == Self::Duration {
                return lasting(&fields);
            }
            Value::Text(self.written(&fields)?)
        } else {
            value
        };
        let target = self.target(&value);
        eval_cast_expr(value, &target)
    }

    /// The type of what it makes of `value`.
    fn target(self, value: &Value) -> ValueType {
        let has_zone = matches!(value, Value::Text(text) if has_zone(text));
        match self {
            Self::Date => ValueType::Date,
            Self::ZonedTime => zoned_time(),
            Self::Time if has_zone => zoned_time(),
            Self::Time | Self::LocalTime => ValueType::LocalTime {
                keyword: Keyword::new("LOCAL TIME"),
                precision: None,
            },
            Self::ZonedDatetime => zoned_datetime(),
            Self::Datetime if has_zone => zoned_datetime(),
            Self::Datetime | Self::LocalDatetime => ValueType::LocalDateTime {
                keyword: Keyword::new("LOCAL DATETIME"),
                precision: None,
            },
            Self::Duration => ValueType::Duration,
        }
    }

    /// The text that says what `fields` do.
    fn written(self, fields: &[(String, Value)]) -> Result<String, ExprEvaluationError> {
        let (has_date, has_time) = match self {
            Self::Date => (true, false),
            Self::Time | Self::LocalTime | Self::ZonedTime => (false, true),
            Self::Datetime | Self::LocalDatetime | Self::ZonedDatetime | Self::Duration => {
                (true, true)
            }
        };
        let mut fields = Fields::of(fields)?;
        let mut text = String::new();
        if has_date {
            let year = fields.take("year").ok_or(INVALID)?;
            let [month, day] = ["month", "day"].map(|name| fields.take(name).unwrap_or(1));
            text = digits(&[year, month, day], &DATE, "-")?;
        }
        if has_date && has_time {
            text.push('T');
        }
        if has_time {
            let clock = TIME.map(|(name, _)| fields.take(name).unwrap_or(0));
            text.push_str(&digits(&clock, &TIME, ":")?);
            let nanos = fields.total(&PARTS)?;
            let nanos = u32::try_from(nanos).map_err(|_| INVALID)?;
            if nanos >= 1_000_000_000 {
                return Err(INVALID);
            }
            write!(text, ".{nanos:09}").map_err(|_| INVALID)?;
        }
        fields.none_left()?;
        Ok(text)
    }
}

/// How long it is from `start` to `end`: in whole months where `qualifier` says `YEAR TO MONTH`, and
/// otherwise in days and parts of them. It is less than nothing if `end` comes first, and `NULL` if
/// one of them is.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for two that are not of a kind, and
/// [`ExprEvaluationError::Beyond`] where it is too long.
pub fn duration_between(
    start: &Value,
    end: &Value,
    qualifier: Option<DurationQualifier>,
) -> Result<Value, ExprEvaluationError> {
    if [start, end].contains(&&Value::Null) {
        return Ok(Value::Null);
    }
    if [start, end]
        .iter()
        .any(|when| matches!(when, Value::Duration(..)))
    {
        return Err(INVALID);
    }
    match qualifier {
        Some(DurationQualifier::YearToMonth) => {
            let age = [end.clone(), start.clone()];
            let age = eval_postgres_function(PostgresFunction::Age, &age)?;
            let Value::Duration(months, _) = age else {
                return Err(INVALID);
            };
            Ok(Value::Duration(months, 0))
        }
        Some(DurationQualifier::DayToSecond) | None => combined(end, BinaryOp::Sub, start),
    }
}

/// The duration that `fields` say together.
fn lasting(fields: &[(String, Value)]) -> Result<Value, ExprEvaluationError> {
    let mut fields = Fields::of(fields)?;
    let (months, nanos) = (fields.total(&MONTHS)?, fields.total(&SPANS)?);
    fields.none_left()?;
    let months = i32::try_from(months).map_err(|_| INVALID)?;
    Ok(Value::Duration(months, nanos))
}

/// The fields of a record that are still to be read.
struct Fields(Vec<(String, i64)>);

impl Fields {
    fn of(fields: &[(String, Value)]) -> Result<Self, ExprEvaluationError> {
        let number = |value: &Value| i64::try_from(value.as_i128()?).ok();
        let all = fields
            .iter()
            .map(|(name, value)| Some((name.to_ascii_lowercase(), number(value)?)));
        Ok(Self(all.collect::<Option<_>>().ok_or(INVALID)?))
    }

    fn take(&mut self, name: &str) -> Option<i64> {
        let at = self.0.iter().position(|(own, _)| own == name)?;
        Some(self.0.swap_remove(at).1)
    }

    /// The sum of those called as `each` says, each so many times.
    fn total(&mut self, each: &[(&str, i64)]) -> Result<i64, ExprEvaluationError> {
        each.iter().try_fold(0_i64, |sum, (name, times)| {
            let some = self.take(name).unwrap_or(0).checked_mul(*times);
            some.and_then(|some| sum.checked_add(some)).ok_or(INVALID)
        })
    }

    /// Refuses a field that nobody asked for, or that is there twice.
    fn none_left(self) -> Result<(), ExprEvaluationError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(INVALID)
        }
    }
}

/// `numbers`, each of as many digits as `fields` says, with `sign` between.
fn digits(
    numbers: &[i64],
    fields: &[(&str, usize)],
    sign: &str,
) -> Result<String, ExprEvaluationError> {
    let digits = numbers.iter().zip(fields).map(|(number, (_, digits))| {
        let number = u64::try_from(*number).map_err(|_| INVALID)?;
        Ok(format!("{number:0digits$}"))
    });
    Ok(digits.collect::<Result<Vec<_>, _>>()?.join(sign))
}

/// Whether the time in `text` says which zone it is of.
fn has_zone(text: &str) -> bool {
    let time = text.find(':').and_then(|at| text.get(at..));
    time.is_some_and(|time| time.contains(['Z', 'z', '+', '-']))
}

fn zoned_time() -> ValueType {
    ValueType::ZonedTime {
        keyword: Keyword::new("ZONED TIME"),
        precision: None,
    }
}

fn zoned_datetime() -> ValueType {
    ValueType::ZonedDateTime {
        keyword: Keyword::new("ZONED DATETIME"),
        precision: None,
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::DurationQualifier::{DayToSecond, YearToMonth};
    use leaph_gql::ast::ExprKind;

    use super::{Constructor, duration_between};

    const DAY: i64 = 86_400_000_000_000;

    fn made(by: Constructor, text: &str) -> Value {
        let made = by.make(Value::Text(text.to_owned()));
        made.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    #[test]
    fn it_is_called_as_it_is_written_and_is_now_what_it_makes() {
        let every = [
            (Constructor::Date, ExprKind::CurrentDate),
            (Constructor::Time, ExprKind::CurrentTime),
            (Constructor::ZonedTime, ExprKind::CurrentTime),
            (Constructor::LocalTime, ExprKind::CurrentLocalTime),
            (Constructor::Datetime, ExprKind::CurrentTimestamp),
            (Constructor::ZonedDatetime, ExprKind::CurrentTimestamp),
            (Constructor::LocalDatetime, ExprKind::CurrentLocalTimestamp),
        ];
        for (constructor, now) in every {
            let name = constructor.name();
            assert_eq!(constructor.now(), Some(now), "{name}");
            let read = leaph_gql::parser::parse(&format!("RETURN {name}()"));
            assert!(read.is_ok(), "{name}: {read:?}");
        }
        assert_eq!(Constructor::Duration.now(), None);
    }

    fn record(fields: &[(&str, i64)]) -> Value {
        let fields = fields.iter();
        let fields = fields.map(|(name, value)| ((*name).to_owned(), Value::Int64(*value)));
        Value::Record(fields.collect())
    }

    #[test]
    fn a_text_says_whether_it_has_a_zone() {
        for (by, text, value) in [
            (Constructor::Date, "1970-01-02", Value::Date(1)),
            (
                Constructor::Time,
                "00:00:01",
                Value::LocalTime(1_000_000_000),
            ),
            (
                Constructor::Time,
                "01:00:00+01:00",
                Value::ZonedTime(3_600_000_000_000, 3600),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00",
                Value::LocalDateTime(86_400, 0),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00-01:00",
                Value::ZonedDateTime(90_000, 0, -3600),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00Z",
                Value::ZonedDateTime(86_400, 0, 0),
            ),
            (
                Constructor::Duration,
                "P1Y2M3D",
                Value::Duration(14, 3 * DAY),
            ),
        ] {
            assert_eq!(made(by, text), value, "{text}");
        }
        assert!(
            Constructor::Date
                .make(Value::Text("2026-02-30".to_owned()))
                .is_err()
        );
        assert_eq!(Constructor::Date.make(Value::Null), Ok(Value::Null));
    }

    #[test]
    fn a_record_says_it_field_by_field() {
        let date = [("year", 2026), ("month", 2), ("day", 3)];
        assert_eq!(
            Constructor::Date.make(record(&date)),
            Ok(made(Constructor::Date, "2026-02-03"))
        );
        assert_eq!(
            Constructor::Date.make(record(&[("Year", 2026)])),
            Ok(made(Constructor::Date, "2026-01-01"))
        );
        let whole = [
            &date[..],
            &[("hour", 4), ("millisecond", 5), ("nanosecond", 6)],
        ]
        .concat();
        assert_eq!(
            Constructor::LocalDatetime.make(record(&whole)),
            Ok(made(Constructor::Datetime, "2026-02-03T04:00:00.005000006"))
        );
        assert_eq!(
            Constructor::LocalTime.make(record(&[("hour", 4), ("minute", 5), ("second", 6)])),
            Ok(made(Constructor::Time, "04:05:06"))
        );
        let long = [("years", 1), ("months", -2), ("weeks", 1), ("seconds", 2)];
        assert_eq!(
            Constructor::Duration.make(record(&long)),
            Ok(Value::Duration(10, 7 * DAY + 2_000_000_000))
        );
        for (by, wrong) in [
            (Constructor::Date, &[("month", 1)][..]),
            (Constructor::Date, &[("year", 2026), ("month", 13)]),
            (Constructor::Date, &[("year", 2026), ("hour", 1)]),
            (Constructor::Date, &[("year", 2026), ("year", 2026)]),
            (Constructor::Date, &[("year", -1)]),
            (Constructor::LocalTime, &[("millisecond", 1000)]),
            (Constructor::Duration, &[("year", 1)]),
            (Constructor::Duration, &[("weeks", i64::MAX)]),
        ] {
            assert!(by.make(record(wrong)).is_err(), "{wrong:?}");
        }
    }

    #[test]
    fn what_is_between_two_is_from_the_first_to_the_second() {
        let date = |text| made(Constructor::Date, text);
        let time = |text| made(Constructor::Datetime, text);
        for (start, end, by, wanted) in [
            (date("2025-01-01"), date("2025-02-15"), None, (0, 45 * DAY)),
            (
                date("2025-02-15"),
                date("2025-01-01"),
                Some(DayToSecond),
                (0, -45 * DAY),
            ),
            (
                date("2024-01-01"),
                date("2025-07-13"),
                Some(YearToMonth),
                (18, 0),
            ),
            (
                date("2025-01-31"),
                date("2025-02-28"),
                Some(YearToMonth),
                (0, 0),
            ),
            (
                date("2025-07-13"),
                date("2024-01-01"),
                Some(YearToMonth),
                (-18, 0),
            ),
            (
                time("2025-01-01T00:00:00"),
                time("2025-01-01T00:00:01"),
                None,
                (0, 1_000_000_000),
            ),
            (
                time("2025-01-01T09:00:00+09:00"),
                time("2025-01-01T00:00:00Z"),
                None,
                (0, 0),
            ),
        ] {
            let between = duration_between(&start, &end, by);
            assert_eq!(
                between,
                Ok(Value::Duration(wanted.0, wanted.1)),
                "{start} {end}"
            );
        }
        let day = date("2025-01-01");
        assert_eq!(duration_between(&day, &Value::Null, None), Ok(Value::Null));
        for wrong in [
            Value::Int64(1),
            Value::Duration(0, 1),
            made(Constructor::Time, "01:02:03"),
        ] {
            assert!(duration_between(&day, &wrong, None).is_err(), "{wrong}");
        }
    }
}
