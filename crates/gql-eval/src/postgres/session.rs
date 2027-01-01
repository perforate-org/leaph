//! What values are to a session whose clocks are not those of UTC, or that has intervals written
//! in a way of its own.
//!
//! A moment is the same everywhere, so only what goes from it to a date, a time of day or a text,
//! and from one of those to it, depends on the zone. Values stay in UTC between functions.

use std::time::Duration;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::{PostgresFunction, TimeField};
use leaph_gql::spelling::{self, IntervalStyle};

use super::zone::Zone;
use super::{INVALID, eval_postgres_function, template, time_field, with_field};
use crate::cast::eval_cast_expr;
use crate::json::{eval_asked, eval_json_function};
use crate::scalar::{ExprEvaluationError, eval_binary_expr};
use crate::temporal::Moment;
use crate::wrong::Unknown;

const OVERFLOW: ExprEvaluationError = ExprEvaluationError::NumericOverflow;

const HOUR: f64 = 3_600.0;

/// The nanoseconds of a day of 24 hours.
const DAY: i64 = 86_400_000_000_000;

/// The zone that the clocks of a session are set to, and how it has intervals written.
///
/// Its functions are those of the same names without a session, which have the clocks of UTC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionZone {
    zone: Zone,
    name: String,
    intervals: IntervalStyle,
}

impl Default for SessionZone {
    /// The one of a session that sets nothing.
    fn default() -> Self {
        Self {
            zone: Zone::Fixed(0),
            name: "UTC".to_owned(),
            intervals: IntervalStyle::default(),
        }
    }
}

impl SessionZone {
    /// The one that `SET TimeZone` makes of `spelt`; `None` when that is none.
    ///
    /// It is a name of the IANA database, a rule as POSIX writes it, or how many hours the clocks
    /// are ahead of UTC. An abbreviation is no name of a session's zone, as it is not one of a
    /// place.
    #[must_use]
    pub fn named(spelt: &str) -> Option<Self> {
        let name = match spelt.parse() {
            Ok(hours) => ahead_by(hours)?,
            Err(_) => spelt.to_owned(),
        };
        let zone = Zone::ruled(&name)?;
        let name = zone.iana_name().map_or(name, str::to_owned);
        Some(Self {
            zone,
            name,
            intervals: IntervalStyle::default(),
        })
    }

    /// The same, in a session that has its intervals written in the style `intervals`.
    #[must_use]
    pub fn writing(self, intervals: IntervalStyle) -> Self {
        Self { intervals, ..self }
    }

    /// Its name, as `SHOW TimeZone` has it. The zone [`named`](Self::named) so is this one.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether its clocks have always been those of UTC and its intervals are written as they are
    /// at first, so that a session is as one without.
    #[must_use]
    pub fn is_usual(&self) -> bool {
        self.zone.is_utc() && self.intervals == IntervalStyle::default()
    }

    /// `value` with the moments in it told by the clocks of the session.
    ///
    /// # Errors
    ///
    /// [`ExprEvaluationError::NumericOverflow`] of a moment too far away.
    pub fn told(&self, value: Value) -> Result<Value, ExprEvaluationError> {
        each(value, &|value| match value {
            Value::ZonedDateTime(seconds, nanos, _) => {
                let ahead = i32::try_from(self.zone.at(seconds).ok_or(OVERFLOW)?);
                let ahead = ahead.map_err(|_| OVERFLOW)?;
                Ok(Value::ZonedDateTime(seconds, nanos, ahead))
            }
            value => Ok(value),
        })
    }

    /// `value` with the moments and the intervals in it as the texts that a client reads.
    ///
    /// # Errors
    ///
    /// Those of [`Self::told`].
    pub fn written(&self, value: Value) -> Result<Value, ExprEvaluationError> {
        each(self.told(value)?, &|value| {
            Ok(match value {
                Value::ZonedDateTime(..) => {
                    spelling::write_on_clock(&value).map_or(value, Value::Text)
                }
                value => self.styled(value),
            })
        })
    }

    /// `value`, as the text that it is in the style of the session if it is an interval.
    fn styled(&self, value: Value) -> Value {
        match value {
            Value::Duration(months, nanos) => Value::Text(self.intervals.write(months, nanos)),
            value => value,
        }
    }

    /// `value`, a moment or a date, as the clocks of the session show it.
    fn shown(&self, value: &Value) -> Result<Value, ExprEvaluationError> {
        match value {
            Value::ZonedDateTime(..) => self.zone.converted(value),
            Value::Date(_) => Ok(Moment::of(value).ok_or(INVALID)?.local()),
            value => Ok(value.clone()),
        }
    }

    /// The moment when the clocks of the session show `value`, if that is a date with or without
    /// a time.
    fn moment(&self, value: Value) -> Result<Value, ExprEvaluationError> {
        match value {
            Value::Date(_) | Value::LocalDateTime(..) => self.zone.converted(&self.shown(&value)?),
            value => Ok(value),
        }
    }

    /// `values`, where dates are moments if one of them is a moment.
    fn alike(&self, values: Vec<Value>) -> Result<Vec<Value>, ExprEvaluationError> {
        if !values.iter().any(has_moment) {
            return Ok(values);
        }
        let values = values.into_iter();
        values
            .map(|value| each(value, &|value| self.moment(value)))
            .collect()
    }

    /// `value` as a `target`.
    ///
    /// # Errors
    ///
    /// Those of [`eval_cast_expr`].
    pub fn cast(&self, value: Value, target: &ValueType) -> Result<Value, ExprEvaluationError> {
        match (value, target) {
            (value, ValueType::NotNull(target)) => self.cast(value, target),
            (Value::List(all), ValueType::List { element_type, .. }) => {
                let all = all.into_iter().map(|value| self.cast(value, element_type));
                eval_cast_expr(Value::List(all.collect::<Result<_, _>>()?), target)
            }
            (Value::Text(spelt), ValueType::ZonedDateTime { .. } | ValueType::DateTime) => {
                if spelling::says_zone(&spelt) {
                    return eval_cast_expr(Value::Text(spelt), target).map(in_utc);
                }
                let (spelt, zone) = match named_zone(&spelt) {
                    Some((spelt, zone)) => (spelt.to_owned(), Some(Zone::of(&zone)?)),
                    None => (spelt, None),
                };
                let read = eval_cast_expr(Value::Text(spelt), target)?;
                let shown = Moment::of(&read).ok_or(INVALID)?.local();
                match zone {
                    Some(zone) => zone.converted(&shown),
                    None => self.moment(shown),
                }
            }
            (value, ValueType::ZonedDateTime { .. } | ValueType::DateTime) => {
                eval_cast_expr(self.moment(value)?, target).map(in_utc)
            }
            (Value::Text(spelt), ValueType::Duration) => {
                let spelt = self.intervals.signed(&spelt).into_owned();
                eval_cast_expr(Value::Text(spelt), target)
            }
            (
                value @ Value::Duration(..),
                ValueType::String { .. } | ValueType::Varchar { .. } | ValueType::Char { .. },
            ) => eval_cast_expr(self.styled(value), target),
            (value, target) => eval_cast_expr(self.told(value)?, target),
        }
    }

    /// `left op right`. Months and whole days are counted by the calendar of the session.
    ///
    /// # Errors
    ///
    /// Those of [`eval_binary_expr`].
    pub fn combine(
        &self,
        left: Value,
        op: BinaryOp,
        right: Value,
    ) -> Result<Value, ExprEvaluationError> {
        let (left, right) = match (left, right) {
            (when @ Value::ZonedDateTime(..), Value::Duration(months, nanos))
                if is_of_days(months, nanos) =>
            {
                let (days, rest) = parted(months, nanos);
                let later = eval_binary_expr(self.shown(&when)?, op, days)?;
                (self.moment(later)?, rest)
            }
            (Value::Duration(months, nanos), when @ Value::ZonedDateTime(..))
                if is_of_days(months, nanos) =>
            {
                let (days, rest) = parted(months, nanos);
                let later = eval_binary_expr(days, op, self.shown(&when)?)?;
                (rest, self.moment(later)?)
            }
            (left, right) => match <[Value; 2]>::try_from(self.alike(vec![left, right])?) {
                Ok([left, right]) => (left, right),
                Err(_) => return Err(INVALID),
            },
        };
        eval_binary_expr(left, op, right)
    }

    /// What `function` makes of `arguments`.
    ///
    /// # Errors
    ///
    /// Those of [`eval_json_function`].
    pub fn json(
        &self,
        function: JsonFunction,
        arguments: Vec<Value>,
    ) -> Result<Value, ExprEvaluationError> {
        let told = arguments.into_iter().map(|value| {
            let told = self.told(value)?;
            each(told, &|value| Ok(self.styled(value)))
        });
        let told = told.collect::<Result<_, _>>()?;
        if matches!(function, JsonFunction::Value | JsonFunction::Query) {
            return eval_asked(function, told, &|value, target| self.cast(value, target));
        }
        eval_json_function(function, told)
    }

    /// What `function` makes of `arguments`.
    ///
    /// # Errors
    ///
    /// Those of [`eval_postgres_function`].
    pub fn function(
        &self,
        function: PostgresFunction,
        arguments: Vec<Value>,
    ) -> Result<Value, ExprEvaluationError> {
        match (function, arguments.as_slice()) {
            (
                PostgresFunction::BeginningOf,
                [
                    Value::Text(field),
                    when @ (Value::ZonedDateTime(..) | Value::Date(_)),
                ],
            ) => {
                let moment = self.moment(when.clone())?;
                with_field((field, when), Unknown::Unit, |field| {
                    self.zone.beginning(field, &moment)
                })
            }
            (
                PostgresFunction::PartOf | PostgresFunction::Extract,
                [Value::Text(field), when @ Value::ZonedDateTime(..)],
            ) => {
                let shown = match time_field(field, when)? {
                    TimeField::Epoch => when.clone(),
                    // A time of day is told with its zone.
                    TimeField::Timezone | TimeField::TimezoneHour | TimeField::TimezoneMinute => {
                        match self.told(when.clone())? {
                            Value::ZonedDateTime(_, _, ahead) => Value::ZonedTime(0, ahead),
                            told => told,
                        }
                    }
                    _ => self.shown(when)?,
                };
                eval_postgres_function(function, &[Value::Text(field.clone()), shown])
            }
            (PostgresFunction::Age, _) => {
                let shown = arguments.iter().map(|value| self.shown(value));
                eval_postgres_function(function, &shown.collect::<Result<Vec<_>, _>>()?)
            }
            (
                PostgresFunction::Shaped,
                [
                    when @ (Value::ZonedDateTime(..) | Value::Date(_)),
                    Value::Text(said),
                ],
            ) => {
                let when = self.moment(when.clone())?;
                template::written_in(&self.zone, &when, said).map(Value::Text)
            }
            (PostgresFunction::MomentRead, [Value::Text(_), Value::Text(said)])
                if !template::says_zone(said) =>
            {
                let read = eval_postgres_function(function, &arguments)?;
                self.moment(Moment::of(&read).ok_or(INVALID)?.local())
            }
            (PostgresFunction::Series, [_, _, Value::Duration(months, nanos)])
                if is_of_days(*months, *nanos) && arguments.iter().any(is_day) =>
            {
                let shown = arguments.iter().map(|value| self.shown(value));
                let made = eval_postgres_function(function, &shown.collect::<Result<Vec<_>, _>>()?);
                each(made?, &|value| self.moment(value))
            }
            (PostgresFunction::Series, [_, _, Value::Duration(..)]) => {
                let moments = arguments.into_iter().map(|value| match value {
                    day @ Value::Date(_) => self.moment(day),
                    value => Ok(value),
                });
                let moments = self.alike(moments.collect::<Result<_, _>>()?)?;
                eval_postgres_function(function, &moments)
            }
            (
                PostgresFunction::Written
                | PostgresFunction::Concat
                | PostgresFunction::ConcatBetween
                | PostgresFunction::Record
                | PostgresFunction::Format
                | PostgresFunction::QuoteLiteral
                | PostgresFunction::QuoteNullable
                | PostgresFunction::ArrayToString,
                _,
            ) => {
                let written = arguments.into_iter().map(|value| self.written(value));
                eval_postgres_function(function, &written.collect::<Result<Vec<_>, _>>()?)
            }
            _ => eval_postgres_function(function, &self.alike(arguments)?),
        }
    }
}

/// The rule of the zone that is always `hours` ahead of UTC, which says how far UTC is.
fn ahead_by(hours: f64) -> Option<String> {
    let seconds = Duration::try_from_secs_f64(hours.abs() * HOUR).ok()?;
    let seconds = i32::try_from(seconds.as_secs()).ok()?;
    let ends = [seconds, seconds.checked_neg()?].map(spelling::write_offset);
    let [ahead, behind] = &ends;
    Some(if hours < 0.0 {
        format!("<{behind}>{ahead}")
    } else {
        format!("<{ahead}>{behind}")
    })
}

/// `value` with `make` done to it, or to each that is in it if it is a list or a record.
pub(crate) fn each<F>(value: Value, make: &F) -> Result<Value, ExprEvaluationError>
where
    F: Fn(Value) -> Result<Value, ExprEvaluationError>,
{
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "nothing else has values in it that a query sees apart"
    )]
    match value {
        Value::List(all) => {
            let all = all.into_iter().map(|value| each(value, make));
            all.collect::<Result<_, _>>().map(Value::List)
        }
        Value::Record(fields) => {
            let fields = fields.into_iter();
            let fields = fields.map(|(name, value)| Ok((name, each(value, make)?)));
            fields.collect::<Result<_, _>>().map(Value::Record)
        }
        value => make(value),
    }
}

/// Whether `value` is a moment or has one in it.
fn has_moment(value: &Value) -> bool {
    match value {
        Value::List(all) => all.iter().any(has_moment),
        value => matches!(value, Value::ZonedDateTime(..)),
    }
}

/// Whether months are counted by a calendar from `value` on, that of the session.
const fn is_day(value: &Value) -> bool {
    matches!(value, Value::ZonedDateTime(..) | Value::Date(_))
}

/// Whether an interval has months or whole days, which the calendar of the session counts. An
/// interval does not tell a day from 24 hours, and `1 day` is said more than `24 hours` is.
const fn is_of_days(months: i32, nanos: i64) -> bool {
    months != 0 || nanos / DAY != 0
}

/// The months and the whole days of an interval, and the rest of it.
const fn parted(months: i32, nanos: i64) -> (Value, Value) {
    let rest = nanos % DAY;
    let days = nanos - rest;
    (Value::Duration(months, days), Value::Duration(0, rest))
}

/// `value` as it is kept, if it is a moment.
fn in_utc(value: Value) -> Value {
    match value {
        Value::ZonedDateTime(seconds, nanos, _) => Value::ZonedDateTime(seconds, nanos, 0),
        value => value,
    }
}

/// `spelt` without the name of a place that ends it, `Asia/Tokyo`, and that name.
fn named_zone(spelt: &str) -> Option<(&str, Value)> {
    let (when, zone) = spelt.trim_end().rsplit_once(' ')?;
    let is_place =
        zone.contains('/') && zone.starts_with(|first: char| first.is_ascii_alphabetic());
    is_place.then(|| (when, Value::Text(zone.to_owned())))
}

#[cfg(feature = "zones")]
#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 16 where `TimeZone` is `America/New_York`.

    use leaph_gql::ast::BinaryOp::{Add, Sub};
    use leaph_gql::ast::{BinaryOp, ValueType};
    use leaph_gql::json::JsonFunction;
    use leaph_gql::parser::parse_value_type;
    use leaph_gql::postgres::PostgresFunction as F;
    use leaph_gql::value::json::Json;

    use super::*;

    fn session() -> SessionZone {
        SessionZone::named("America/New_York").expect("a zone")
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn kind(name: &str) -> ValueType {
        parse_value_type(name).expect("a type")
    }

    fn cast(spelt: &str, name: &str) -> Value {
        let cast = session().cast(text(spelt), &kind(name));
        cast.unwrap_or_else(|why| panic!("{spelt}: {why}"))
    }

    /// The moment that `spelt` is.
    fn at(spelt: &str) -> Value {
        cast(spelt, "ZONED DATETIME")
    }

    fn local(spelt: &str) -> Value {
        cast(spelt, "LOCAL DATETIME")
    }

    fn date(spelt: &str) -> Value {
        cast(spelt, "DATE")
    }

    /// `value` as a client is told it.
    fn said(value: Value) -> String {
        match session().function(F::Written, vec![value]) {
            Ok(Value::Text(said)) => said,
            other => panic!("{other:?}"),
        }
    }

    fn made(function: F, arguments: &[Value]) -> String {
        let made = session().function(function, arguments.to_vec());
        said(made.unwrap_or_else(|why| panic!("{function:?}: {why}")))
    }

    const MONTH: Value = Value::Duration(1, 0);

    #[test]
    fn a_text_without_a_zone_is_of_the_session() {
        for (spelt, wanted) in [
            ("2026-01-02 03:04", "2026-01-02 03:04:00-05"),
            ("2026-07-02", "2026-07-02 00:00:00-04"),
            ("2026-03-08 02:30", "2026-03-08 03:30:00-04"),
            ("2026-11-01 01:30", "2026-11-01 01:30:00-05"),
            ("2026-01-01 03:00Z", "2025-12-31 22:00:00-05"),
            ("2026-01-01 03:00+09", "2025-12-31 13:00:00-05"),
            ("2026-01-01 03:00 Asia/Tokyo", "2025-12-31 13:00:00-05"),
            ("Jul 1, 2026 12:00 Europe/Paris ", "2026-07-01 06:00:00-04"),
            ("7/1/2026", "2026-07-01 00:00:00-04"),
        ] {
            assert_eq!(said(at(spelt)), wanted, "{spelt}");
            assert!(matches!(at(spelt), Value::ZonedDateTime(_, _, 0)));
        }
        let nowhere = session().cast(
            text("2026-01-01 03:00 Asia/Nowhere"),
            &kind("ZONED DATETIME"),
        );
        assert_eq!(
            nowhere.map_err(|why| why.to_string()),
            Err("time zone \"Asia/Nowhere\" not recognized".to_owned())
        );
    }

    #[test]
    fn what_a_moment_is_cast_to_is_what_the_clocks_show() {
        let evening = at("2026-01-01 03:00Z");
        for (name, wanted) in [
            ("DATE", "2025-12-31"),
            ("LOCAL DATETIME", "2025-12-31 22:00:00"),
            ("LOCAL TIME", "22:00:00"),
            ("ZONED TIME", "22:00:00-05"),
            ("ZONED DATETIME NOT NULL", "2025-12-31 22:00:00-05"),
        ] {
            let cast = session().cast(evening.clone(), &kind(name));
            assert_eq!(said(cast.expect("a value")), wanted, "{name}");
        }
        for (value, wanted) in [
            (date("2026-01-01"), "2026-01-01 00:00:00-05"),
            (local("2026-07-01 12:00"), "2026-07-01 12:00:00-04"),
        ] {
            let cast = session().cast(value, &kind("ZONED DATETIME"));
            assert_eq!(said(cast.expect("a value")), wanted);
        }
        let all = Value::List(vec![evening]);
        let dates = session().cast(all, &kind("LIST<DATE>"));
        assert_eq!(dates, Ok(Value::List(vec![date("2025-12-31")])));
    }

    #[test]
    fn a_date_beside_a_moment_is_one_of_the_session() {
        let greatest = [at("2026-04-01 02:00Z"), local("2026-03-31 23:00")];
        assert_eq!(made(F::Greatest, &greatest), "2026-03-31 23:00:00-04");
    }

    #[test]
    fn months_go_by_the_calendar_of_the_session() {
        let combined = |left: Value, op: BinaryOp, right: Value| {
            said(session().combine(left, op, right).expect("a value"))
        };
        let (noon, two) = (at("2026-02-08 12:00"), 7_200_000_000_000);
        assert_eq!(combined(noon.clone(), Add, MONTH), "2026-03-08 12:00:00-04");
        assert_eq!(
            combined(Value::Duration(1, two), Add, noon),
            "2026-03-08 14:00:00-04"
        );
        let april = at("2026-04-08 12:00");
        assert_eq!(
            combined(april.clone(), Sub, MONTH),
            "2026-03-08 12:00:00-04"
        );
        assert_eq!(
            combined(april.clone(), Add, Value::Duration(0, two)),
            "2026-04-08 14:00:00-04"
        );
        // The first of the two half past ones, of which the calendar would find the second.
        let (first, hours) = (at("2026-11-01 05:30Z"), Value::Duration(0, two));
        let later = "2026-11-01 02:30:00-05";
        assert_eq!(combined(first.clone(), Add, hours.clone()), later);
        assert_eq!(combined(hours, Add, first), later);
        assert_eq!(combined(april, Sub, local("2026-04-08 11:00")), "01:00:00");
        assert_eq!(combined(date("2026-04-08"), Add, MONTH), "2026-05-08");
    }

    #[test]
    fn whole_days_go_by_the_calendar_of_the_session() {
        let before = at("2026-03-07 12:00");
        for (op, days, hours, wanted) in [
            (Add, 1, 0, "2026-03-08 12:00:00-04"),
            (Add, 1, 2, "2026-03-08 14:00:00-04"),
            (Add, 0, 23, "2026-03-08 12:00:00-04"),
            (Add, -1, -2, "2026-03-06 10:00:00-05"),
            (Sub, -1, 0, "2026-03-08 12:00:00-04"),
            (Sub, 127, 0, "2025-10-31 12:00:00-04"),
        ] {
            let step = Value::Duration(0, days * DAY + hours * (DAY / 24));
            let later = session().combine(before.clone(), op, step.clone());
            assert_eq!(said(later.expect("a value")), wanted, "{step:?}");
            if op == Add {
                let later = session().combine(step, op, before.clone());
                assert_eq!(said(later.expect("a value")), wanted);
            }
        }
    }

    #[test]
    fn functions_go_by_the_clocks_of_the_session() {
        let night = || at("2026-04-01 02:00Z");
        for (function, arguments, wanted) in [
            (
                F::BeginningOf,
                vec![text("month"), night()],
                "2026-03-01 00:00:00-05",
            ),
            (
                F::BeginningOf,
                vec![text("day"), date("2026-04-01")],
                "2026-04-01 00:00:00-04",
            ),
            (
                F::BeginningOf,
                vec![text("hour"), at("2026-11-01 06:30Z")],
                "2026-11-01 01:00:00-05",
            ),
            (
                F::BeginningOf,
                vec![text("day"), night(), text("Asia/Tokyo")],
                "2026-03-31 11:00:00-04",
            ),
            (F::Extract, vec![text("hour"), night()], "22"),
            (F::Extract, vec![text("epoch"), night()], "1775008800"),
            (F::Extract, vec![text("timezone"), night()], "-14400"),
            (F::Extract, vec![text("timezone_hour"), night()], "-4"),
            (F::PartOf, vec![text("dow"), night()], "2"),
            (
                F::Age,
                vec![night(), at("2026-03-01 05:00Z")],
                "30 days 22:00:00",
            ),
            (
                F::Shaped,
                vec![night(), text("YYYY-MM-DD HH24:MI TZ tz TZH TZM OF")],
                "2026-03-31 22:00 EDT edt -04 00 -04",
            ),
            (
                F::Shaped,
                vec![date("2026-04-01"), text("YYYY-MM-DD HH24:MI TZ")],
                "2026-04-01 00:00 EDT",
            ),
            (
                F::MomentRead,
                vec![text("2026-04-01 02"), text("YYYY-MM-DD HH24")],
                "2026-04-01 02:00:00-04",
            ),
            (
                F::MomentRead,
                vec![text("2026-04-01 02 +03"), text("YYYY-MM-DD HH24 TZH")],
                "2026-03-31 19:00:00-04",
            ),
            (
                F::MomentRead,
                vec![Value::Int32(0)],
                "1969-12-31 19:00:00-05",
            ),
            (
                F::Concat,
                vec![text("at "), night()],
                "at 2026-03-31 22:00:00-04",
            ),
            (
                F::Format,
                vec![text("%s %L"), night(), night()],
                "2026-03-31 22:00:00-04 '2026-03-31 22:00:00-04'",
            ),
            (
                F::Written,
                vec![Value::List(vec![night()])],
                "{\"2026-03-31 22:00:00-04\"}",
            ),
            (
                F::InZone,
                vec![text("Asia/Tokyo"), night()],
                "2026-04-01 11:00:00",
            ),
            (
                F::InZone,
                vec![text("Asia/Tokyo"), local("2026-04-01 02:00")],
                "2026-03-31 13:00:00-04",
            ),
            (
                F::BinOf,
                vec![
                    Value::Duration(0, 86_400_000_000_000),
                    night(),
                    local("2026-01-01"),
                ],
                "2026-03-31 01:00:00-04",
            ),
        ] {
            assert_eq!(made(function, &arguments), wanted, "{function:?}");
        }
        let json = session().json(JsonFunction::ToJson, vec![night()]);
        let wanted = Json::text("2026-03-31T22:00:00-04:00");
        assert_eq!(json, Ok(Value::Json(wanted)));
    }

    #[test]
    fn a_row_tells_its_moments_by_the_clock_of_the_session() {
        let row = [Value::Int64(1), at("2026-04-01 02:00Z")];
        let wanted = "(1,\"2026-03-31 22:00:00-04\")";
        assert_eq!(made(F::Record, &row), wanted);
    }

    #[test]
    fn a_series_of_months_is_of_the_calendar_of_the_session() {
        for (first, last, step, wanted) in [
            (
                at("2026-02-08 12:00"),
                at("2026-04-09"),
                MONTH,
                "{\"2026-02-08 12:00:00-05\",\"2026-03-08 12:00:00-04\",\"2026-04-08 12:00:00-04\"}",
            ),
            (
                date("2026-03-01"),
                date("2026-04-01"),
                MONTH,
                "{\"2026-03-01 00:00:00-05\",\"2026-04-01 00:00:00-04\"}",
            ),
            (
                date("2026-03-08"),
                date("2026-03-09"),
                Value::Duration(0, DAY),
                "{\"2026-03-08 00:00:00-05\",\"2026-03-09 00:00:00-04\"}",
            ),
            (
                date("2026-03-01"),
                local("2026-03-01 01:00"),
                Value::Duration(0, 3_600_000_000_000),
                "{\"2026-03-01 00:00:00-05\",\"2026-03-01 01:00:00-05\"}",
            ),
            (
                local("2026-02-08"),
                local("2026-03-08"),
                MONTH,
                "{\"2026-02-08 00:00:00\",\"2026-03-08 00:00:00\"}",
            ),
        ] {
            assert_eq!(made(F::Series, &[first, last, step]), wanted);
        }
    }

    #[test]
    fn a_zone_is_set_as_in_postgresql() {
        for (spelt, name, moment) in [
            ("asia/tokyo", "Asia/Tokyo", "2026-01-01 09:00:00+09"),
            ("5", "<+05>-05", "2026-01-01 05:00:00+05"),
            ("+9", "<+09>-09", "2026-01-01 09:00:00+09"),
            ("-5.5", "<-05:30>+05:30", "2025-12-31 18:30:00-05:30"),
            ("<+09>-09", "<+09>-09", "2026-01-01 09:00:00+09"),
            ("+09:00", "+09:00", "2025-12-31 15:00:00-09"),
            ("UTC+3", "UTC+3", "2025-12-31 21:00:00-03"),
            ("JST-9", "JST-9", "2026-01-01 09:00:00+09"),
            ("EST5EDT", "EST5EDT", "2025-12-31 19:00:00-05"),
            ("est", "EST", "2025-12-31 19:00:00-05"),
            ("utc", "UTC", "2026-01-01 00:00:00+00"),
        ] {
            let zone = SessionZone::named(spelt).unwrap_or_else(|| panic!("{spelt}"));
            assert_eq!(zone.name(), name);
            assert_eq!(SessionZone::named(name).as_ref(), Some(&zone), "{spelt}");
            let new_year = Value::ZonedDateTime(1_767_225_600, 0, 0);
            let written = zone.function(F::Written, vec![new_year]);
            assert_eq!(written, Ok(text(moment)), "{spelt}");
        }
        for spelt in ["Mars/One", "jst", "PST", "200", "nan", "z", ""] {
            assert_eq!(SessionZone::named(spelt), None, "{spelt}");
        }
    }

    #[test]
    fn a_zone_that_has_always_been_utc_is() {
        let is_utc = |name| SessionZone::named(name).map(|zone| zone.is_usual());
        for name in ["UTC", "Etc/UTC", "GMT", "Zulu", "0", "UTC0"] {
            assert_eq!(is_utc(name), Some(true), "{name}");
        }
        for name in ["Europe/London", "Africa/Abidjan", "Asia/Tokyo", "1", "EST"] {
            assert_eq!(is_utc(name), Some(false), "{name}");
        }
    }

    #[test]
    fn intervals_are_written_in_the_style_of_the_session() {
        let session = SessionZone::default().writing(IntervalStyle::Iso8601);
        assert!(SessionZone::default().is_usual());
        assert_eq!(SessionZone::default().name(), "UTC");
        assert!(!session.is_usual());
        assert_eq!(session.name(), "UTC");
        let span = Value::Duration(14, DAY);
        let many = Value::List(vec![span.clone(), Value::Null]);
        for (value, name, wanted) in [
            (span.clone(), "STRING", "P1Y2M1D"),
            (span.clone(), "VARCHAR(3)", "P1Y"),
        ] {
            assert_eq!(session.cast(value, &kind(name)), Ok(text(wanted)), "{name}");
        }
        let texts = Ok(Value::List(vec![text("P1Y2M1D"), Value::Null]));
        assert_eq!(session.cast(many.clone(), &kind("LIST<STRING>")), texts);
        assert_eq!(
            session.cast(span.clone(), &ValueType::Duration),
            Ok(span.clone())
        );
        assert_eq!(
            session.cast(Value::Bool(true), &kind("STRING")),
            Ok(text("true"))
        );
        for (function, arguments, wanted) in [
            (F::Written, vec![span.clone()], "P1Y2M1D"),
            (F::Concat, vec![text("in "), span.clone()], "in P1Y2M1D"),
            (F::Format, vec![text("%L"), span.clone()], "'P1Y2M1D'"),
            (
                F::Record,
                vec![span.clone(), Value::Int32(1)],
                "(P1Y2M1D,1)",
            ),
        ] {
            assert_eq!(session.function(function, arguments), Ok(text(wanted)));
        }
        let json = session.json(JsonFunction::ToJson, vec![span.clone()]);
        assert_eq!(json, Ok(Value::Json(Json::text("P1Y2M1D"))));
        assert_eq!(session.told(span.clone()), Ok(span.clone()));
        assert_eq!(session.written(many), texts);
        let doubled = session.function(F::Greatest, vec![span.clone(), Value::Duration(0, 0)]);
        assert_eq!(doubled, Ok(span));
    }

    #[test]
    fn a_sign_is_read_in_the_style_of_the_session() {
        let read = |style| {
            let session = SessionZone::default().writing(style);
            session.cast(text("-1 2:00"), &ValueType::Duration)
        };
        let two = DAY / 12;
        assert_eq!(
            read(IntervalStyle::Postgres),
            Ok(Value::Duration(0, two - DAY))
        );
        assert_eq!(
            read(IntervalStyle::Standard),
            Ok(Value::Duration(0, -two - DAY))
        );
    }

    #[test]
    fn what_is_told_is_ahead_by_the_zone() {
        let tokyo = SessionZone::named("Asia/Tokyo").expect("a zone");
        let told = tokyo.told(Value::ZonedDateTime(0, 0, 0));
        assert_eq!(told, Ok(Value::ZonedDateTime(0, 0, 32_400)));
        assert_eq!(tokyo.told(Value::Int32(1)), Ok(Value::Int32(1)));
    }
}
