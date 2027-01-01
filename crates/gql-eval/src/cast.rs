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
use leaph_gql::spelling::{self, Kind};

use leaph_gql::value::json::{Json, JsonRef, Node};

use crate::postgres::of_digits;
use crate::scalar::{ExprEvaluationError, convert_number};
use crate::store::{NotStored, store};
use crate::temporal::{self, Clock, Moment};
use crate::wrong::{Beyond, Misspelt, Unknown};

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
            kept(all, target)
        }
        (Value::Text(spelt), ValueType::Json) => {
            let read = store(Value::Text(spelt.clone()), target);
            read.map_err(|why| misspelt(why, spelt, target))
        }
        (value, ValueType::Json) => kept(value, target),
        (value, target) if value.is_numeric() && !is_open(target) => convert_number(value, target),
        (Value::Text(spelt), target) => of_text(spelt, target),
        (value, target) => match instant(&value, target) {
            Some(value) => temporal::rounded(value, target).ok_or_else(|| beyond(target)),
            None => kept(value, target),
        },
    }
}

/// What `spelt` says as a `target`, in the words of GQL or else in those of PostgreSQL, such as
/// `2026-01-02 03:04`, `1 day` or `{1,2}`.
fn of_text(spelt: String, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    let read = spelling::read(&spelt, target);
    let own = store(Value::Text(spelt.clone()), target);
    match (own, read) {
        (Ok(value), _) => Ok(value),
        // The entries of an array are texts yet.
        (Err(_), Some(entries @ Value::List(_))) => {
            let target = spelling::as_deep(target, &entries);
            eval_cast_expr(entries, &target)
        }
        (Err(_), Some(read)) => store(read, target).map_err(|why| misspelt(why, spelt, target)),
        (Err(why), None) => Err(misspelt(why, spelt, target)),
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
            let plain = plain.ok_or_else(|| uncastable(&Value::Json(whole.clone()), target))?;
            return eval_cast_expr(plain, target);
        }
    };
    kept(parts, target)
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

/// `value` as [`store`] has it where `target` is declared.
fn kept(value: Value, target: &ValueType) -> Result<Value, ExprEvaluationError> {
    let from = Kind::of(&value);
    store(value, target).map_err(|why| match (why, Kind::declared(target)) {
        (NotStored::OutOfRange, _) => beyond(target),
        (NotStored::Vector(why), _) => ExprEvaluationError::Vector(why),
        (_, Some(to)) => ExprEvaluationError::Uncastable(from, to),
        (_, None) => ExprEvaluationError::InvalidValue,
    })
}

/// That `target` has no room for a value.
fn beyond(target: &ValueType) -> ExprEvaluationError {
    Kind::declared(target).map_or(ExprEvaluationError::NumericOverflow, |kind| {
        ExprEvaluationError::Beyond(Beyond::of(kind))
    })
}

/// That no cast makes a `target` of `value`.
fn uncastable(value: &Value, target: &ValueType) -> ExprEvaluationError {
    Kind::declared(target).map_or(ExprEvaluationError::InvalidValue, |to| {
        ExprEvaluationError::Uncastable(Kind::of(value), to)
    })
}

/// Why `text` is no `target`, when that is `why` it was not stored as one.
fn misspelt(why: NotStored, text: String, target: &ValueType) -> ExprEvaluationError {
    match (why, target) {
        (NotStored::Vector(why), _) => ExprEvaluationError::Vector(why),
        (_, ValueType::Enumerated(of)) => Unknown::Label(text, of.name().to_owned()).error(),
        (
            NotStored::OutOfRange,
            ValueType::Decimal {
                precision: Some(_), ..
            },
        ) => ExprEvaluationError::NumericPrecisionOverflow,
        (NotStored::OutOfRange, _) => {
            ExprEvaluationError::Misspelt(Box::new(Misspelt::beyond(text, target)))
        }
        (_, ValueType::Bytes { .. } | ValueType::Binary { .. } | ValueType::Varbinary { .. })
            if let Some(why) = text
                .strip_prefix("\\x")
                .and_then(|digits| of_digits(digits).err()) =>
        {
            why
        }
        _ => ExprEvaluationError::Misspelt(Box::new(Misspelt::malformed(text, target))),
    }
}

/// Whether `text` says a value of the type `target`.
pub(crate) fn is_read(text: &str, target: &ValueType) -> bool {
    let read = spelling::read(text, target).unwrap_or_else(|| Value::Text(text.to_owned()));
    store(read, target).is_ok()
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
    }

    #[test]
    fn a_vector_is_cast_from_and_to_a_text_and_numbers() {
        let vector = |spelt: &str| Value::Vector(spelt.parse().expect("a vector"));
        let reals = |all: &[f32]| Value::List(all.iter().copied().map(Value::Float32).collect());
        for (value, target, made) in [
            (text("[1, 2.5]"), "VECTOR", vector("[1,2.5]")),
            (text("[1,2]"), "VECTOR(2)", vector("[1,2]")),
            (
                Value::List(vec![Value::Int32(1), Value::Float64(0.1)]),
                "VECTOR(2)",
                vector("[1,0.1]"),
            ),
            (vector("[1,2]"), "VECTOR(2)", vector("[1,2]")),
            (vector("[1,2]"), "STRING", text("[1,2]")),
            (vector("[1,2]"), "LIST<FLOAT32>", reals(&[1.0, 2.0])),
        ] {
            assert_eq!(cast(value.clone(), target), Ok(made), "{value:?} {target}");
        }
        for (value, target, why) in [
            (
                text("1,2"),
                "VECTOR",
                "invalid input syntax for type vector: \"1,2\"",
            ),
            (
                text("[4e38]"),
                "VECTOR",
                "\"[4e38]\" is out of range for type vector",
            ),
            (
                text("[]"),
                "VECTOR",
                "vector must have at least 1 dimension",
            ),
            (text("[NaN]"), "VECTOR", "NaN not allowed in vector"),
            (vector("[1,2]"), "VECTOR(3)", "expected 3 dimensions, not 2"),
            (text("[1,2]"), "VECTOR(3)", "expected 3 dimensions, not 2"),
            (
                Value::List(vec![Value::Int32(1), Value::Null]),
                "VECTOR",
                "array must not contain nulls",
            ),
            (
                Value::Int32(1),
                "VECTOR",
                "cannot cast type integer to vector",
            ),
        ] {
            assert_eq!(refused(value, target), why);
        }
    }

    #[test]
    fn a_number_is_read_in_other_bases_and_in_groups() {
        for (spelt, target, made) in [
            ("0x10", "INT32", Value::Int32(16)),
            (" -0X1f ", "INT64", Value::Int64(-31)),
            ("1_000", "INT16", Value::Int16(1000)),
        ] {
            assert_eq!(cast(text(spelt), target), Ok(made), "{spelt}");
        }
        let thousand = cast(text("1_000.5"), "DECIMAL(10, 1)");
        assert_eq!(thousand, cast(text("1000.5"), "DECIMAL(10, 1)"));
        assert!(thousand.is_ok(), "{thousand:?}");
        for (spelt, target, why) in [
            (
                "0xffffffffff",
                "INT32",
                "value \"0xffffffffff\" is out of range for type integer",
            ),
            (
                "1__0",
                "INT32",
                "invalid input syntax for type integer: \"1__0\"",
            ),
            (
                "1_000",
                "FLOAT64",
                "invalid input syntax for type double precision: \"1_000\"",
            ),
        ] {
            assert_eq!(refused(text(spelt), target), why);
        }
    }

    /// Why `value` is no `target`.
    fn refused(value: Value, target: &str) -> String {
        let why = cast(value, target).expect_err("no such value");
        why.to_string()
    }

    #[test]
    fn a_text_that_says_no_value_is_told_with_the_type_that_it_is_not_of() {
        const UNREAD: &str = "invalid input syntax for type ";
        for (spelt, target, name) in [
            ("five", "INT32", "integer"),
            ("", "INT64", "bigint"),
            (" 1x", "INT16", "smallint"),
            ("1.5", "INT32", "integer"),
            ("x", "DECIMAL(9, 2)", "numeric"),
            ("x", "FLOAT64", "double precision"),
            ("maybe", "BOOL", "boolean"),
            ("a0eebc99", "UUID", "uuid"),
            ("10.1", "INET", "inet"),
            ("10.1.2.3/8", "CIDR", "cidr"),
            ("a", "DATE", "date"),
            ("zz:01", "LOCAL TIME", "time"),
            ("x", "ZONED TIME", "time with time zone"),
            ("x", "LOCAL DATETIME", "timestamp"),
            ("x 01", "ZONED DATETIME", "timestamp with time zone"),
            ("zz 1 day", "DURATION", "interval"),
            ("soon", "DURATION", "interval"),
        ] {
            let whole = format!("{UNREAD}{name}: \"{spelt}\"");
            assert_eq!(refused(text(spelt), target), whole);
        }
        for (value, target, whole) in [
            (text("{"), "JSON", "invalid input syntax for type json"),
            (text("a\\1"), "BYTES", "invalid input syntax for type bytea"),
            (text("\\x1g"), "BYTES", "invalid hexadecimal digit: \"g\""),
            (
                text("\\x01f"),
                "BYTES",
                "invalid hexadecimal data: odd number of digits",
            ),
            (
                text("{1,{2}}"),
                "LIST<INT64>",
                "malformed array literal: \"{1,{2}}\"",
            ),
            (
                text("{{1,2},{3}}"),
                "LIST<INT64>",
                "malformed array literal: \"{{1,2},{3}}\"",
            ),
            (
                text("{1,2"),
                "LIST<INT64>",
                "malformed array literal: \"{1,2\"",
            ),
            (
                text("{a}"),
                "LIST<INT64>",
                "invalid input syntax for type bigint: \"a\"",
            ),
            (
                Value::List(vec![text("1"), Value::Null]),
                "LIST<DATE>",
                "invalid input syntax for type date: \"1\"",
            ),
        ] {
            assert_eq!(refused(value, target), whole);
        }
    }

    #[test]
    fn a_value_that_a_type_has_no_room_for_is_told_with_it() {
        let time = |spelt: &str| format!("date/time field value out of range: \"{spelt}\"");
        for (spelt, target) in [
            ("2020-13-01", "DATE"),
            ("2026-01-02 25:00", "DATE"),
            ("2020-02-30 01:02", "LOCAL DATETIME"),
            ("2020-01-01 25:00", "ZONED DATETIME"),
            ("25:00", "LOCAL TIME"),
        ] {
            assert_eq!(refused(text(spelt), target), time(spelt));
        }
        for (value, target, whole) in [
            (
                text("99999999999"),
                "INT32",
                "value \"99999999999\" is out of range for type integer",
            ),
            (
                text("1e60"),
                "FLOAT32",
                "\"1e60\" is out of range for type real",
            ),
            (
                text("99999999999999 days"),
                "DURATION",
                "interval field value out of range: \"99999999999999 days\"",
            ),
            (text("12345"), "DECIMAL(3, 0)", "numeric field overflow"),
            (
                Value::Int64(12_345),
                "DECIMAL(3, 0)",
                "numeric field overflow",
            ),
            (Value::Int64(99_999), "INT16", "smallint out of range"),
            (Value::Float64(1e30), "INT32", "integer out of range"),
            (Value::Float64(1e30), "INT64", "bigint out of range"),
            (Value::Int64(-1), "UINT32", "OID out of range"),
            (
                Value::Float64(1e300),
                "FLOAT32",
                "value out of range: overflow",
            ),
        ] {
            assert_eq!(refused(value, target), whole);
        }
    }

    #[test]
    fn a_value_of_a_type_that_is_cast_to_no_other_is_told_with_both() {
        for (value, target, whole) in [
            (Value::Int32(1), "UUID", "integer to uuid"),
            (Value::Int64(1), "DATE", "bigint to date"),
            (Value::Int64(1), "CIDR", "bigint to cidr"),
            (
                Value::Date(2),
                "LOCAL TIME",
                "date to time without time zone",
            ),
            (
                Value::LocalTime(5),
                "DATE",
                "time without time zone to date",
            ),
            (Value::Bool(true), "DATE", "boolean to date"),
            (Value::Bool(true), "INT64", "boolean to bigint"),
            (Value::Bytes(vec![0; 16]), "UUID", "bytea to uuid"),
            (Value::Bytes(vec![1]), "JSON", "bytea to jsonb"),
            (
                Value::Json("{}".parse().expect("a document")),
                "INT32",
                "jsonb to integer",
            ),
        ] {
            assert_eq!(refused(value, target), format!("cannot cast type {whole}"));
        }
    }

    #[test]
    fn a_text_becomes_the_value_that_it_spells() {
        let date = cast(text("2020-01-02"), "DATE");
        assert_eq!(date, Ok(Value::Date(18_263)));
        assert_eq!(cast(text(" 5 "), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(cast(text("t"), "BOOL"), Ok(Value::Bool(true)));
        assert_eq!(cast(text("1.5"), "FLOAT64"), Ok(Value::Float64(1.5)));
        assert!(cast(text("300"), "UINT8").is_err());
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
    }

    #[test]
    fn a_list_is_cast_element_by_element() {
        let spelt = Value::List(vec![text("1"), Value::Null]);
        assert_eq!(
            cast(spelt.clone(), "LIST<INT32>"),
            Ok(Value::List(vec![Value::Int32(1), Value::Null]))
        );
    }

    #[test]
    fn a_number_is_cut_or_kept_as_the_target_has_it() {
        assert_eq!(cast(Value::Float64(5.9), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(cast(Value::Int64(5), "STRING | INT64"), Ok(Value::Int64(5)));
    }
}
