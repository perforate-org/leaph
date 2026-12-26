//! What values are to a session whose clocks are not those of UTC.
//!
//! A moment is the same everywhere, so only what goes from it to a date, a time of day or a text,
//! and from one of those to it, depends on the zone. Values stay in UTC between functions.

use leaph_gql::ast::{BinaryOp, CmpOp, ValueType};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::{PostgresFunction, TimeField};
use leaph_gql::{Value, spelling};

use super::zone::Zone;
use super::{INVALID, eval_postgres_function, template};
use crate::cast::eval_cast_expr;
use crate::json::eval_json_function;
use crate::scalar::{ExprEvaluationError, eval_binary_expr, eval_compare_expr};
use crate::temporal::Moment;

const OVERFLOW: ExprEvaluationError = ExprEvaluationError::NumericOverflow;

/// The zone that the clocks of a session are set to.
///
/// Its functions are those of the same names without a session, which have the clocks of UTC.
#[derive(Debug)]
pub struct SessionZone(Zone);

impl SessionZone {
    /// The one called `name`, as in `AT TIME ZONE`; `None` when nothing is.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Zone::named(name).map(Self)
    }

    /// `value` with the moments in it told by the clocks of the session.
    ///
    /// # Errors
    ///
    /// [`ExprEvaluationError::NumericOverflow`] of a moment too far away.
    pub fn told(&self, value: Value) -> Result<Value, ExprEvaluationError> {
        each(value, &|value| match value {
            Value::ZonedDateTime(seconds, nanos, _) => {
                let ahead = i32::try_from(self.0.at(seconds).ok_or(OVERFLOW)?);
                let ahead = ahead.map_err(|_| OVERFLOW)?;
                Ok(Value::ZonedDateTime(seconds, nanos, ahead))
            }
            value => Ok(value),
        })
    }

    /// `value`, a moment or a date, as the clocks of the session show it.
    fn shown(&self, value: &Value) -> Result<Value, ExprEvaluationError> {
        match value {
            Value::ZonedDateTime(..) => self.0.converted(value),
            Value::Date(_) => Ok(Moment::of(value).ok_or(INVALID)?.local()),
            value => Ok(value.clone()),
        }
    }

    /// The moment when the clocks of the session show `value`, if that is a date with or without
    /// a time.
    fn moment(&self, value: Value) -> Result<Value, ExprEvaluationError> {
        match value {
            Value::Date(_) | Value::LocalDateTime(..) => self.0.converted(&self.shown(&value)?),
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
                let read = eval_cast_expr(Value::Text(spelt), target)?;
                self.moment(Moment::of(&read).ok_or(INVALID)?.local())
            }
            (value, ValueType::ZonedDateTime { .. } | ValueType::DateTime) => {
                eval_cast_expr(self.moment(value)?, target).map(in_utc)
            }
            (value, target) => eval_cast_expr(self.told(value)?, target),
        }
    }

    /// `left op right`.
    ///
    /// # Errors
    ///
    /// Those of [`eval_compare_expr`].
    pub fn compare(
        &self,
        left: Value,
        op: CmpOp,
        right: Value,
    ) -> Result<Value, ExprEvaluationError> {
        match <[Value; 2]>::try_from(self.alike(vec![left, right])?) {
            Ok([left, right]) => eval_compare_expr(left, op, right),
            Err(_) => Err(INVALID),
        }
    }

    /// `left op right`. Months are counted by the calendar of the session.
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
            (when @ Value::ZonedDateTime(..), Value::Duration(months, nanos)) if months != 0 => {
                let later = eval_binary_expr(self.shown(&when)?, op, Value::Duration(months, 0))?;
                (self.moment(later)?, Value::Duration(0, nanos))
            }
            (Value::Duration(months, nanos), when @ Value::ZonedDateTime(..)) if months != 0 => {
                let later = eval_binary_expr(Value::Duration(months, 0), op, self.shown(&when)?)?;
                (Value::Duration(0, nanos), self.moment(later)?)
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
        let told = arguments.into_iter().map(|value| self.told(value));
        eval_json_function(function, told.collect::<Result<_, _>>()?)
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
                let field = TimeField::named(field).ok_or(INVALID)?;
                self.0.beginning(field, &self.moment(when.clone())?)
            }
            (
                PostgresFunction::PartOf | PostgresFunction::Extract,
                [Value::Text(field), when @ Value::ZonedDateTime(..)],
            ) => {
                let shown = match TimeField::named(field).ok_or(INVALID)? {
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
                template::written_in(&self.0, &when, said).map(Value::Text)
            }
            (PostgresFunction::MomentRead, [Value::Text(_), Value::Text(said)])
                if !template::says_zone(said) =>
            {
                let read = eval_postgres_function(function, &arguments)?;
                self.moment(Moment::of(&read).ok_or(INVALID)?.local())
            }
            (PostgresFunction::Series, [_, _, Value::Duration(months, _)])
                if *months != 0 && arguments.iter().any(is_day) =>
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
                | PostgresFunction::Format
                | PostgresFunction::QuoteLiteral
                | PostgresFunction::QuoteNullable
                | PostgresFunction::ArrayToString,
                _,
            ) => {
                let written = arguments.into_iter().map(|value| {
                    each(self.told(value)?, &|value| {
                        Ok(match value {
                            Value::ZonedDateTime(..) => {
                                spelling::write_on_clock(&value).map_or(value, Value::Text)
                            }
                            value => value,
                        })
                    })
                });
                eval_postgres_function(function, &written.collect::<Result<Vec<_>, _>>()?)
            }
            _ => eval_postgres_function(function, &self.alike(arguments)?),
        }
    }
}

/// `value` with `make` done to it, or to each that is in it if it is a list or a record.
fn each<F>(value: Value, make: &F) -> Result<Value, ExprEvaluationError>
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

/// `value` as it is kept, if it is a moment.
fn in_utc(value: Value) -> Value {
    match value {
        Value::ZonedDateTime(seconds, nanos, _) => Value::ZonedDateTime(seconds, nanos, 0),
        value => value,
    }
}

#[cfg(feature = "zones")]
#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 16 where `TimeZone` is `America/New_York`.

    use leaph_gql::ast::BinaryOp::{Add, Sub};
    use leaph_gql::ast::{BinaryOp, CmpOp, ValueType};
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
        ] {
            assert_eq!(said(at(spelt)), wanted, "{spelt}");
            assert!(matches!(at(spelt), Value::ZonedDateTime(_, _, 0)));
        }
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
        let evening = at("2026-01-01 03:00Z");
        for (other, op, is) in [
            (local("2025-12-31 22:00"), CmpOp::Eq, true),
            (date("2025-12-31"), CmpOp::Gt, true),
            (date("2026-01-01"), CmpOp::Lt, true),
            (evening.clone(), CmpOp::Ne, false),
        ] {
            let found = session().compare(evening.clone(), op, other);
            assert_eq!(found, Ok(Value::Bool(is)));
        }
        let dates = session().compare(date("2026-01-01"), CmpOp::Eq, date("2026-01-01"));
        assert_eq!(dates, Ok(Value::Bool(true)));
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
    fn a_zone_that_nobody_knows_is_none() {
        assert!(SessionZone::named("Nowhere/Land").is_none());
        let tokyo = SessionZone::named("Asia/Tokyo").expect("a zone");
        let told = tokyo.told(Value::ZonedDateTime(0, 0, 0));
        assert_eq!(told, Ok(Value::ZonedDateTime(0, 0, 32_400)));
        assert_eq!(tokyo.told(Value::Int32(1)), Ok(Value::Int32(1)));
    }
}
