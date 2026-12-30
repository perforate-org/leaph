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
use leaph_gql::spelling;

use leaph_gql::value::json::{Json, JsonRef, Node};

use crate::postgres::NotSearched;
use crate::scalar::{ExprEvaluationError, convert_number};
use crate::store::{NotStored, store};
use crate::temporal::{self, Clock, Moment};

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
        (Value::Json(whole), target) if !is_open(target) => of_json(&whole, target),
        (value, ValueType::Char { length, .. }) => text(&value, Some(length.unwrap_or(1))),
        (Value::List(all), ValueType::List { element_type, .. }) => {
            let all = all
                .into_iter()
                .map(|value| eval_cast_expr(value, element_type));
            let all = all.collect::<Result<_, _>>().map(Value::List)?;
            store(all, target).map_err(refused)
        }
        (Value::Text(spelt), ValueType::Json) => {
            store(Value::Text(spelt), target).map_err(|why| misspelt(why, target))
        }
        (value, ValueType::Json) => store(value, target).map_err(refused),
        (value, target) if value.is_numeric() && !is_open(target) => convert_number(value, target),
        (Value::Text(spelt), target) => of_text(spelt, target),
        (value, target) => match instant(&value, target) {
            Some(value) => {
                temporal::rounded(value, target).ok_or(ExprEvaluationError::NumericOverflow)
            }
            None => store(value, target).map_err(refused),
        },
    }
}

/// What `spelt` says as a `target`, in the words of GQL or else in those of PostgreSQL, such as
/// `2026-01-02 03:04`, `1 day` or `{1,2}`.
fn of_text(spelt: String, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    let read = spelling::read(&spelt, target);
    let own = store(Value::Text(spelt), target);
    match (own, read) {
        (Ok(value), _) => Ok(value),
        // The entries of an array are texts yet.
        (Err(_), Some(entries @ Value::List(_))) => {
            let target = spelling::as_deep(target, &entries);
            eval_cast_expr(entries, &target)
        }
        (Err(_), Some(read)) => store(read, target).map_err(|why| misspelt(why, target)),
        (Err(why), None) => Err(misspelt(why, target)),
    }
}

/// What the document `whole` says as a `target`: a string is cast as a text is, a number or a
/// truth value as one, an array to a list and an object to a record of their parts, and a `null`
/// is a NULL.
fn of_json(whole: &Json, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    if *target == ValueType::Json {
        return Ok(Value::Json(whole.clone()));
    }
    let part = |part: JsonRef<'_>, target| eval_cast_expr(Value::Json(part.to_json()), target);
    let parts = match (whole.root().node(), target) {
        (Node::Null, _) => return Ok(Value::Null),
        (Node::Array(items), ValueType::List { element_type, .. }) => {
            let all = items.map(|item| part(item, element_type));
            Value::List(all.collect::<Result<_, _>>()?)
        }
        (Node::Object(_), ValueType::Record { fields, .. }) => {
            let all = fields.iter().map(|field| {
                let value = whole.root().field(&field.name);
                let value = value.map_or(Ok(Value::Null), |value| part(value, &field.value_type));
                Ok((field.name.clone(), value?))
            });
            Value::Record(all.collect::<Result<_, _>>()?)
        }
        _ => {
            let plain = whole.root().plain();
            let plain = plain.ok_or(ExprEvaluationError::InvalidValue)?;
            return eval_cast_expr(plain, target);
        }
    };
    store(parts, target).map_err(refused)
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

/// Why a text is no `target`, when that is `why` it was not stored as one.
fn misspelt(why: NotStored, target: &ValueType) -> ExprEvaluationError {
    match (refused(why), target) {
        (
            ExprEvaluationError::InvalidValue,
            ValueType::Date
            | ValueType::Time
            | ValueType::LocalTime { .. }
            | ValueType::ZonedTime { .. }
            | ValueType::LocalDateTime { .. }
            | ValueType::Timestamp
            | ValueType::DateTime
            | ValueType::ZonedDateTime { .. }
            | ValueType::Duration,
        ) => ExprEvaluationError::MisspeltTime,
        (ExprEvaluationError::InvalidValue, ValueType::TsVector) => {
            ExprEvaluationError::Search(NotSearched::Vector)
        }
        (ExprEvaluationError::InvalidValue, ValueType::TsQuery) => {
            ExprEvaluationError::Search(NotSearched::Query)
        }
        (ExprEvaluationError::InvalidValue, _) => ExprEvaluationError::Misspelt,
        (refused, _) => refused,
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
        Value::Inet(address) => address.block().to_string(),
        value => value.to_string(),
    };
    let most = most.map_or(usize::MAX, |most| {
        usize::try_from(most).unwrap_or(usize::MAX)
    });
    Ok(Value::Text(whole.chars().take(most).collect()))
}

/// `value`, a date or a time or both, as `target`, another type of them that it can give.
fn instant(value: &Value, target: &ValueType) -> Option<Value> {
    match target {
        ValueType::Date => Moment::of(value)?.date(),
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => {
            Moment::of(value).map(Moment::local)
        }
        ValueType::DateTime => Moment::of(value)?.instant(),
        ValueType::ZonedDateTime { .. } => Moment::of(value)?.zoned(),
        ValueType::Time => Clock::of(value).map(Clock::time),
        ValueType::LocalTime { .. } => Clock::of(value).map(Clock::local),
        ValueType::ZonedTime { .. } => Clock::of(value).map(Clock::zoned),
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
    fn an_array_in_the_words_of_postgresql_may_have_several_dimensions() {
        let list = |all: &[i32]| Value::List(all.iter().copied().map(Value::Int32).collect());
        let two = Value::List(vec![list(&[1, 2]), list(&[3, 4])]);
        assert_eq!(cast(text("{{1,2},{3,4}}"), "LIST<INT32>"), Ok(two.clone()));
        // A list of lists is not one of integers in GQL.
        assert!(cast(two, "LIST<INT32>").is_err());
    }

    #[test]
    fn a_text_is_read_in_the_words_of_postgresql_too() {
        for (spelt, target, value) in [
            (
                "1970-01-02 01:00",
                "LOCAL DATETIME",
                Value::LocalDateTime(90_000, 0),
            ),
            (
                "1970-01-01 09:00+09",
                "ZONED DATETIME",
                Value::ZonedDateTime(0, 0, 32_400),
            ),
            (
                "1 day 02:00",
                "DURATION",
                Value::Duration(0, 93_600_000_000_000),
            ),
            ("P1D", "DURATION", Value::Duration(0, 86_400_000_000_000)),
            ("\\x01ff", "BYTES", Value::Bytes(vec![1, 255])),
            (
                "{1,NULL}",
                "LIST<INT64>",
                Value::List(vec![Value::Int64(1), Value::Null]),
            ),
        ] {
            assert_eq!(cast(text(spelt), target), Ok(value), "{spelt}");
        }
        let time = ExprEvaluationError::MisspeltTime;
        for (spelt, target, why) in [
            ("soon", "DURATION", time),
            ("{a}", "LIST<INT64>", ExprEvaluationError::Misspelt),
            ("{", "JSON", ExprEvaluationError::Misspelt),
            ("a", "DATE", time),
            ("2026-01-02 25:00", "DATE", time),
            ("2026-01-02 25:00", "LOCAL DATETIME", time),
            ("25:00", "LOCAL TIME", time),
        ] {
            assert_eq!(cast(text(spelt), target), Err(why), "{spelt}");
        }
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
            Err(ExprEvaluationError::Misspelt)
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
    fn a_uuid_is_told_from_the_text_that_shows_it() {
        let shown = text("a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11");
        let uuid = cast(text("{A0EEBC999C0B4EF8BB6D6BB9BD380A11}"), "UUID").expect("a UUID");
        assert_ne!(uuid, shown);
        let kept = store(
            uuid.clone(),
            &parse_value_type("VARCHAR(36)").expect("a type"),
        );
        assert_eq!(kept, Ok(shown.clone()));
        let short = parse_value_type("VARCHAR(35)").expect("a type");
        assert_eq!(store(uuid.clone(), &short), Err(NotStored::TooLong));
        assert_eq!(cast(uuid.clone(), "UUID NOT NULL"), Ok(uuid.clone()));
        assert_eq!(cast(uuid, "STRING"), Ok(shown));
        for (other, why) in [
            (text("a0eebc99"), ExprEvaluationError::Misspelt),
            (Value::Bytes(vec![0; 16]), ExprEvaluationError::InvalidValue),
        ] {
            assert_eq!(cast(other, "UUID"), Err(why));
        }
    }

    #[test]
    fn an_address_is_cast_as_postgresql_does() {
        let shown = |value: Result<Value, _>| value.map(|value| value.to_string());
        for (from, by, to, made) in [
            ("10.1.2.3/8", "INET", "INET", "10.1.2.3/8"),
            ("10.1.2.3/8", "INET", "CIDR", "10.0.0.0/8"),
            ("10.1.2.3", "INET", "STRING", "10.1.2.3/32"),
            ("10.1", "CIDR", "INET", "10.1.0.0/16"),
            ("10.1", "CIDR", "CIDR", "10.1.0.0/16"),
            ("10.1.2.3", "CIDR", "STRING", "10.1.2.3/32"),
            ("10.1.2.3", "CIDR", "INET", "10.1.2.3"),
        ] {
            let read = cast(text(from), by).expect("an address");
            assert_eq!(
                shown(cast(read, to)).as_deref(),
                Ok(made),
                "{from} {by} {to}"
            );
        }
        for (spelt, by) in [("10.1", "INET"), ("10.1.2.3/8", "CIDR")] {
            assert_eq!(cast(text(spelt), by), Err(ExprEvaluationError::Misspelt));
        }
        for by in ["INET", "CIDR"] {
            assert_eq!(
                cast(Value::Int64(1), by),
                Err(ExprEvaluationError::UnsupportedNumericConversion)
            );
        }
    }

    #[test]
    fn a_document_is_cast_as_what_it_holds() {
        let json = |spelt: &str| cast(text(spelt), "JSON").expect("a document");
        let whole = json(r#"{"a": [1, "2"], "b": null}"#);
        assert_eq!(cast(whole.clone(), "JSON NOT NULL"), Ok(whole.clone()));
        assert_eq!(cast(whole.clone(), "INT32 | JSON"), Ok(whole.clone()));
        let shown = text(r#"{"a": [1, "2"], "b": null}"#);
        assert_eq!(cast(whole.clone(), "STRING"), Ok(shown));
        assert_eq!(cast(json("\"a\""), "STRING"), Ok(text("\"a\"")));
        let parts = vec![
            (
                "a".to_owned(),
                Value::List(vec![Value::Int32(1), Value::Int32(2)]),
            ),
            ("c".to_owned(), Value::Null),
        ];
        let record = "RECORD {a LIST<INT32>, c DATE}";
        assert_eq!(cast(whole.clone(), record), Ok(Value::Record(parts)));
        for (spelt, target, value) in [
            ("5", "INT32", Value::Int32(5)),
            ("\"5\"", "INT32", Value::Int32(5)),
            ("5.5", "FLOAT64", Value::Float64(5.5)),
            ("true", "BOOL", Value::Bool(true)),
            ("null", "BOOL", Value::Null),
            ("\"2020-01-02\"", "DATE", Value::Date(18_263)),
            ("[]", "LIST<INT32>", Value::List(Vec::new())),
        ] {
            assert_eq!(cast(json(spelt), target), Ok(value), "{spelt}");
        }
        for (spelt, target) in [("[1]", "INT32"), ("{}", "BOOL"), ("1", "LIST<INT32>")] {
            assert!(cast(json(spelt), target).is_err(), "{spelt}");
        }
        assert_eq!(cast(Value::Int64(1), "JSON"), Ok(json("1")));
        let list = Value::List(vec![text("a"), Value::Null]);
        assert_eq!(cast(list, "JSON"), Ok(json("[\"a\", null]")));
        for (refused, why) in [
            (text("{"), ExprEvaluationError::Misspelt),
            (text(""), ExprEvaluationError::Misspelt),
            (Value::Bytes(vec![1]), ExprEvaluationError::InvalidValue),
        ] {
            assert_eq!(cast(refused.clone(), "JSON"), Err(why), "{refused}");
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
            Err(ExprEvaluationError::MisspeltTime)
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
