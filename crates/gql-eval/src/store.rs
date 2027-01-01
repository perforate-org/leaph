//! What a value is once it is kept where a type is declared: a property of a graph type, a
//! column of a table.
//!
//! This is the store assignment of SQL and GQL, and stricter than a `CAST`: a value is kept if
//! the declared type can say the same, and refused otherwise, never cut short or wrapped around.
//! What only loses digits after those that the type has is rounded, as a `FLOAT32` or a
//! `DECIMAL(10, 2)` does with any number.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "every kind of value or type that a rule does not name is refused"
)]

use leaph_decimal::{Decimal, ParseError};
use leaph_gql::Value;
use leaph_gql::ast::{Keyword, ValueType};
use leaph_gql::temporal;
use leaph_gql::value::cmp::compare_values;
use std::cmp::Ordering;
use std::fmt;

use leaph_gql::value::json::Json;
use leaph_gql::value::network::Network;
use leaph_gql::value::vector::{Vector, VectorError};

use crate::scalar::convert_number;
use crate::temporal::rounded;

/// Why a value cannot be kept as the type that is declared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every host maps each cause to its own error and must notice a new one"
)]
pub enum NotStored {
    /// It is NULL where the type is `NOT NULL`.
    Null,
    /// It is of another kind, or a text that says none of the type.
    Mistyped,
    /// It is a number that the type has no room for, or has only when it is changed.
    OutOfRange,
    /// It is longer than the type allows.
    TooLong,
    /// It is no vector, or one with another count of numbers.
    Vector(VectorError),
}

impl fmt::Display for NotStored {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Null => "null where the type is not null",
            Self::Mistyped => "of another type",
            Self::OutOfRange => "out of the range of the type",
            Self::TooLong => "too long for the type",
            Self::Vector(why) => return why.fmt(f),
        })
    }
}

impl std::error::Error for NotStored {}

/// Whether [`store`] keeps values as `declared`: no value is ever a reference to a graph or a
/// binding table, and what the types are that a host adds is for the host to say.
#[must_use]
pub fn is_storable(declared: &ValueType) -> bool {
    match declared {
        ValueType::Path
        | ValueType::GraphRef { .. }
        | ValueType::NodeRef { .. }
        | ValueType::EdgeRef { .. }
        | ValueType::BindingTableRef { .. }
        | ValueType::ExtensionType { .. }
        | ValueType::Nothing
        | ValueType::Null => false,
        #[cfg(not(feature = "f128"))]
        ValueType::Float128 => false,
        #[cfg(not(feature = "f256"))]
        ValueType::Float256 => false,
        ValueType::List { element_type, .. } => is_storable(element_type),
        ValueType::Record { fields, .. } => {
            fields.iter().all(|field| is_storable(&field.value_type))
        }
        ValueType::ClosedDynamicUnion(members) => members.iter().all(is_storable),
        ValueType::NotNull(inner) => is_storable(inner),
        _ => true,
    }
}

/// `value` as what of a text is searched, or what it is searched for, as `declared` says.
fn searched(value: Value, declared: &ValueType) -> Result<Value, NotStored> {
    let of_vector = matches!(declared, ValueType::TsVector);
    let read = match &value {
        Value::Text(text) if of_vector => text.parse().map(Value::TsVector),
        Value::Text(text) => text.parse().map(Value::TsQuery),
        Value::TsVector(_) if of_vector => return Ok(value),
        Value::TsQuery(_) if !of_vector => return Ok(value),
        _ => return Err(NotStored::Mistyped),
    };
    read.map_err(|_| NotStored::Mistyped)
}

/// `value` as it is kept where `declared` is the type.
///
/// Numbers go from one numeric type to another when they come out the same, but for the rounding
/// of digits that a `FLOAT` or a `DECIMAL` does not have. A text becomes any other type that it
/// spells a value of, since that is how a date or an exact number reaches a query from JSON or
/// from a literal in quotes; nothing but a UUID becomes a text.
/// JSON is any value that [it has words for](Json::of). A date and time without a zone is one
/// of UTC where a zone is wanted. `CHAR(n)` is not padded.
///
/// # Errors
///
/// [`NotStored`], whatever `declared` is if it is not [storable](is_storable).
pub fn store(value: Value, declared: &ValueType) -> Result<Value, NotStored> {
    if value == Value::Null {
        return match declared {
            ValueType::NotNull(_) => Err(NotStored::Null),
            _ => Ok(value),
        };
    }
    match declared {
        ValueType::NotNull(inner) => store(value, inner),
        ValueType::Any | ValueType::AnyValue | ValueType::AnyPropertyValue => Ok(value),
        ValueType::Bool { .. } => match value {
            Value::Bool(_) => Ok(value),
            Value::Text(text) => boolean(&text).ok_or(NotStored::Mistyped),
            _ => Err(NotStored::Mistyped),
        },
        ValueType::String {
            min_length,
            max_length,
        } => text(value, *min_length, *max_length),
        ValueType::Char { length, .. } => text(value, None, Some(length.unwrap_or(1))),
        ValueType::Varchar { max_length, .. } => text(value, None, *max_length),
        ValueType::Bytes { max_length } | ValueType::Varbinary { max_length, .. } => {
            bytes(value, None, *max_length)
        }
        ValueType::Enumerated(of) => match value {
            Value::Text(text) if of.has(&text) => Ok(Value::Text(text)),
            _ => Err(NotStored::Mistyped),
        },
        ValueType::Uuid => uuid(value),
        ValueType::Inet => inet(value),
        ValueType::Cidr => cidr(value),
        ValueType::TsVector | ValueType::TsQuery => searched(value, declared),
        ValueType::Vector { dimensions } => vector(value, *dimensions),
        ValueType::Json => match value {
            Value::Json(_) => Ok(value),
            Value::Text(text) => text
                .parse()
                .map_err(|_| NotStored::Mistyped)
                .map(Value::Json),
            value => Json::of(&value).map(Value::Json).ok_or(NotStored::Mistyped),
        },
        ValueType::Binary { length } => {
            let length = length.unwrap_or(1);
            bytes(value, Some(length), Some(length))
        }
        ValueType::Date
        | ValueType::Time
        | ValueType::LocalTime { .. }
        | ValueType::ZonedTime { .. }
        | ValueType::DateTime
        | ValueType::LocalDateTime { .. }
        | ValueType::ZonedDateTime { .. }
        | ValueType::Timestamp => {
            let value = instant(value, declared).ok_or(NotStored::Mistyped)?;
            rounded(value, declared).ok_or(NotStored::OutOfRange)
        }
        ValueType::Duration | ValueType::DurationYearToMonth | ValueType::DurationDayToSecond => {
            duration(value, declared)
        }
        ValueType::List {
            element_type,
            max_length,
            ..
        } => list(value, element_type, *max_length),
        ValueType::Record { fields, .. } => {
            let Value::Record(kept) = value else {
                return Err(NotStored::Mistyped);
            };
            record(kept, fields)
        }
        ValueType::ClosedDynamicUnion(members) => union(&value, members),
        ValueType::Path
        | ValueType::GraphRef { .. }
        | ValueType::NodeRef { .. }
        | ValueType::EdgeRef { .. }
        | ValueType::BindingTableRef { .. }
        | ValueType::ExtensionType { .. }
        | ValueType::Nothing
        | ValueType::Null => Err(NotStored::Mistyped),
        ValueType::Int8 { .. }
        | ValueType::Int16 { .. }
        | ValueType::Int32 { .. }
        | ValueType::Int64 { .. }
        | ValueType::IntPrecision { .. }
        | ValueType::Int128 { .. }
        | ValueType::Int256 { .. }
        | ValueType::Uint8 { .. }
        | ValueType::Uint16 { .. }
        | ValueType::Uint32 { .. }
        | ValueType::Uint64 { .. }
        | ValueType::UintPrecision { .. }
        | ValueType::Uint128 { .. }
        | ValueType::Uint256 { .. } => number(value, declared, Rounding::Refused),
        ValueType::Float16 { .. }
        | ValueType::Float32 { .. }
        | ValueType::Float64 { .. }
        | ValueType::Float128
        | ValueType::Float256
        | ValueType::FloatPrecision { .. }
        | ValueType::Decimal { .. } => number(value, declared, Rounding::Allowed),
    }
}

/// `value` as a UUID.
fn uuid(value: Value) -> Result<Value, NotStored> {
    match value {
        Value::Uuid(_) => Ok(value),
        Value::Text(text) => {
            let read = text.trim().parse();
            read.map_err(|_| NotStored::Mistyped).map(Value::Uuid)
        }
        _ => Err(NotStored::Mistyped),
    }
}

/// `value` as a vector, of `dimensions` numbers if that is said.
fn vector(value: Value, dimensions: Option<u64>) -> Result<Value, NotStored> {
    let vector = match value {
        Value::Vector(vector) => vector,
        Value::Text(text) => text.parse().map_err(|why| match why {
            VectorError::Malformed => NotStored::Mistyped,
            VectorError::TooGreat => NotStored::OutOfRange,
            why => NotStored::Vector(why),
        })?,
        Value::List(all) => {
            let real = ValueType::Float32 {
                keyword: Keyword::new("FLOAT32"),
            };
            let numbers = all.into_iter().map(|one| {
                if one == Value::Null {
                    return Err(NotStored::Vector(VectorError::Null));
                }
                match number(one, &real, Rounding::Allowed)? {
                    Value::Float32(number) => Ok(number),
                    _ => Err(NotStored::Mistyped),
                }
            });
            let numbers = numbers.collect::<Result<Vec<_>, _>>()?;
            Vector::new(numbers).map_err(NotStored::Vector)?
        }
        _ => return Err(NotStored::Mistyped),
    };
    let found = vector.dimensions();
    match dimensions {
        Some(wanted) if u64::try_from(found) != Ok(wanted) => {
            Err(NotStored::Vector(VectorError::Unexpected { wanted, found }))
        }
        _ => Ok(Value::Vector(vector)),
    }
}

/// `value` as an address of the Internet.
fn inet(value: Value) -> Result<Value, NotStored> {
    match value {
        Value::Inet(address) | Value::Cidr(address) => Ok(Value::Inet(address)),
        Value::Text(text) => {
            let read = Network::read(&text);
            read.map_err(|_| NotStored::Mistyped).map(Value::Inet)
        }
        _ => Err(NotStored::Mistyped),
    }
}

/// `value` as a network of the Internet: that of an address, but a text may name no host in it.
fn cidr(value: Value) -> Result<Value, NotStored> {
    match value {
        Value::Inet(address) => Ok(Value::Cidr(address.network())),
        Value::Cidr(_) => Ok(value),
        Value::Text(text) => {
            let read = Network::read_block(&text);
            read.map_err(|_| NotStored::Mistyped).map(Value::Cidr)
        }
        _ => Err(NotStored::Mistyped),
    }
}

/// Whether a number may lose digits that its type does not have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rounding {
    Refused,
    Allowed,
}

/// `value` as the numeric type `declared`.
fn number(value: Value, declared: &ValueType, rounding: Rounding) -> Result<Value, NotStored> {
    let value = match value {
        Value::Text(text) => spelt(text.trim(), declared)?,
        value => value,
    };
    if !value.is_numeric() {
        return Err(NotStored::Mistyped);
    }
    let kept = convert_number(value.clone(), declared).map_err(|_| NotStored::OutOfRange)?;
    let is_same = || compare_values(&value, &kept) == Some(Ordering::Equal);
    if rounding == Rounding::Allowed || is_same() {
        Ok(kept)
    } else {
        Err(NotStored::OutOfRange)
    }
}

/// The number that `text` spells, as exactly as `declared` can use it.
fn spelt(text: &str, declared: &ValueType) -> Result<Value, NotStored> {
    match declared {
        ValueType::Float16 { .. }
        | ValueType::Float32 { .. }
        | ValueType::Float64 { .. }
        | ValueType::Float128
        | ValueType::Float256
        | ValueType::FloatPrecision { .. } => {
            let float = text.parse().map(Value::Float64);
            return float.map_err(|_| NotStored::Mistyped);
        }
        ValueType::Decimal {
            precision, scale, ..
        } => {
            let scale = match (precision, scale) {
                (None, _) => Decimal::DIGITS,
                (Some(_), None) => 0,
                (Some(_), Some(scale)) => u32::try_from(*scale).unwrap_or(u32::MAX),
            };
            let rounded = Decimal::parse_rounded(text, scale);
            return rounded.map(Value::Decimal).map_err(unread);
        }
        _ => {}
    }
    let integer = || text.parse().ok().map(Value::Int128);
    let natural = || text.parse().ok().map(Value::Uint128);
    let signed = || leaph_gql::types::Int256::parse(text).map(Value::Int256);
    let unsigned = || leaph_gql::types::Uint256::parse(text).map(Value::Uint256);
    integer()
        .or_else(natural)
        .or_else(signed)
        .or_else(unsigned)
        .map_or_else(|| text.parse().map(Value::Decimal).map_err(unread), Ok)
}

/// Why a text is no decimal.
fn unread(error: ParseError) -> NotStored {
    match error {
        ParseError::Malformed => NotStored::Mistyped,
        ParseError::TooManyDigits => NotStored::OutOfRange,
    }
}

/// The truth value that `text` spells, by the spellings PostgreSQL takes.
fn boolean(text: &str) -> Option<Value> {
    let is = |words: &[&str]| {
        words
            .iter()
            .any(|word| text.trim().eq_ignore_ascii_case(word))
    };
    if is(&["true", "t", "yes", "y", "on", "1"]) {
        Some(Value::Bool(true))
    } else if is(&["false", "f", "no", "n", "off", "0"]) {
        Some(Value::Bool(false))
    } else {
        None
    }
}

/// `value`, a text of at least `least` and at most `most` characters.
fn text(value: Value, least: Option<u64>, most: Option<u64>) -> Result<Value, NotStored> {
    let text = match value {
        Value::Text(text) => text,
        Value::Uuid(uuid) => uuid.to_string(),
        Value::TsVector(vector) => vector.to_string(),
        Value::TsQuery(query) => query.to_string(),
        Value::Vector(vector) => vector.to_string(),
        Value::Inet(address) | Value::Cidr(address) => address.block().to_string(),
        _ => return Err(NotStored::Mistyped),
    };
    if least.is_some() || most.is_some() {
        within(text.chars().count(), least, most)?;
    }
    Ok(Value::Text(text))
}

/// `value`, at least `least` and at most `most` bytes.
fn bytes(value: Value, least: Option<u64>, most: Option<u64>) -> Result<Value, NotStored> {
    let Value::Bytes(bytes) = value else {
        return Err(NotStored::Mistyped);
    };
    within(bytes.len(), least, most)?;
    Ok(Value::Bytes(bytes))
}

/// Whether `length` is at least `least` and at most `most`.
fn within(length: usize, least: Option<u64>, most: Option<u64>) -> Result<(), NotStored> {
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    if most.is_some_and(|most| length > most) {
        Err(NotStored::TooLong)
    } else if least.is_some_and(|least| length < least) {
        Err(NotStored::OutOfRange)
    } else {
        Ok(())
    }
}

/// `value` as `declared`, a type of dates and times.
fn instant(value: Value, declared: &ValueType) -> Option<Value> {
    match (declared, value) {
        (_, Value::Text(text)) => read_instant(text.trim(), declared),
        (ValueType::Date, value @ Value::Date(_))
        | (ValueType::Time, value @ Value::Time(_))
        | (ValueType::LocalTime { .. }, value @ Value::LocalTime(_))
        | (ValueType::ZonedTime { .. }, value @ Value::ZonedTime(..))
        | (ValueType::DateTime, value @ Value::DateTime(..))
        | (
            ValueType::LocalDateTime { .. } | ValueType::Timestamp,
            value @ Value::LocalDateTime(..),
        )
        | (ValueType::ZonedDateTime { .. }, value @ Value::ZonedDateTime(..)) => Some(value),
        // The same instant, told with another zone.
        (ValueType::DateTime, Value::ZonedDateTime(secs, nanos, _)) => {
            Some(Value::DateTime(secs, nanos))
        }
        (ValueType::ZonedDateTime { .. }, Value::DateTime(secs, nanos)) => {
            Some(Value::ZonedDateTime(secs, nanos, 0))
        }
        _ => None,
    }
}

/// What `text` says as `declared`, a type of dates and times.
fn read_instant(text: &str, declared: &ValueType) -> Option<Value> {
    match declared {
        ValueType::Date => temporal::parse_date(text).map(Value::Date),
        ValueType::Time => temporal::parse_time(text).map(Value::Time),
        ValueType::LocalTime { .. } => temporal::parse_local_time(text).map(Value::LocalTime),
        ValueType::ZonedTime { .. } => {
            temporal::parse_zoned_time(text).map(|(nanos, offset)| Value::ZonedTime(nanos, offset))
        }
        ValueType::DateTime => {
            temporal::parse_datetime(text).map(|(secs, nanos)| Value::DateTime(secs, nanos))
        }
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => {
            temporal::parse_local_datetime(text)
                .map(|(secs, nanos)| Value::LocalDateTime(secs, nanos))
        }
        ValueType::ZonedDateTime { .. } => temporal::parse_zoned_datetime(text)
            .map(|(secs, nanos, offset)| Value::ZonedDateTime(secs, nanos, offset)),
        _ => None,
    }
}

/// `value` as `declared`, a type of durations.
fn duration(value: Value, declared: &ValueType) -> Result<Value, NotStored> {
    let (months, nanos) = match value {
        Value::Duration(months, nanos) => (months, nanos),
        Value::Text(text) => temporal::parse_duration(text.trim()).ok_or(NotStored::Mistyped)?,
        _ => return Err(NotStored::Mistyped),
    };
    let fits = match declared {
        ValueType::DurationYearToMonth => nanos == 0,
        ValueType::DurationDayToSecond => months == 0,
        _ => true,
    };
    if fits {
        Ok(Value::Duration(months, nanos))
    } else {
        Err(NotStored::OutOfRange)
    }
}

/// `value`, a list of at most `most` elements, each kept as `element`.
fn list(value: Value, element: &ValueType, most: Option<u64>) -> Result<Value, NotStored> {
    let all = match value {
        Value::List(all) => all,
        Value::Vector(vector) => vector
            .numbers()
            .iter()
            .copied()
            .map(Value::Float32)
            .collect(),
        _ => return Err(NotStored::Mistyped),
    };
    within(all.len(), None, most)?;
    let all = all.into_iter().map(|value| store(value, element));
    all.collect::<Result<_, _>>().map(Value::List)
}

/// `kept`, a record of just the fields `declared`, in their order; a field it lacks is NULL.
fn record(
    mut kept: Vec<(String, Value)>,
    declared: &[leaph_gql::ast::RecordFieldType],
) -> Result<Value, NotStored> {
    let mut all = Vec::with_capacity(declared.len());
    for field in declared {
        let at = kept.iter().position(|(name, _)| *name == field.name);
        let value = at.map_or(Value::Null, |at| kept.swap_remove(at).1);
        all.push((field.name.clone(), store(value, &field.value_type)?));
    }
    if kept.is_empty() {
        Ok(Value::Record(all))
    } else {
        Err(NotStored::Mistyped)
    }
}

/// `value` as the first of `members` that keeps it as it is, or else the first that keeps it.
fn union(value: &Value, members: &[ValueType]) -> Result<Value, NotStored> {
    let all = members.iter().map(|member| store(value.clone(), member));
    let mut first = Err(NotStored::Mistyped);
    for kept in all {
        match kept {
            Ok(kept) if kept == *value => return Ok(kept),
            Ok(kept) if first.is_err() => first = Ok(kept),
            Err(why) if first == Err(NotStored::Mistyped) => first = Err(why),
            Ok(_) | Err(_) => {}
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::parser::parse_value_type;

    fn kept(value: Value, declared: &str) -> Result<Value, NotStored> {
        let declared = parse_value_type(declared).expect("a type");
        assert!(is_storable(&declared), "{declared:?}");
        store(value, &declared)
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn decimal(text: &str) -> Value {
        Value::Decimal(text.parse().expect("a decimal"))
    }

    #[test]
    fn a_number_is_kept_when_an_integer_type_can_say_it() {
        assert_eq!(kept(Value::Int64(5), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(kept(Value::Float64(5.0), "INT32"), Ok(Value::Int32(5)));
        assert_eq!(kept(text(" 5 "), "UINT8"), Ok(Value::Uint8(5)));
        assert_eq!(kept(text("5.0"), "INT64"), Ok(Value::Int64(5)));
        for value in [
            Value::Int64(1 << 40),
            Value::Float64(5.5),
            Value::Float64(f64::NAN),
            decimal("0.1"),
            text("5.5"),
        ] {
            assert_eq!(
                kept(value.clone(), "INT32"),
                Err(NotStored::OutOfRange),
                "{value:?}"
            );
        }
        assert_eq!(kept(Value::Int64(-1), "UINT64"), Err(NotStored::OutOfRange));
        assert_eq!(kept(Value::Bool(true), "INT32"), Err(NotStored::Mistyped));
        assert_eq!(kept(text("five"), "INT32"), Err(NotStored::Mistyped));
    }

    #[test]
    fn a_number_is_rounded_to_the_digits_that_its_type_has() {
        assert_eq!(
            kept(Value::Float64(0.1), "FLOAT32"),
            Ok(Value::Float32(0.1))
        );
        assert_eq!(kept(text("0.125"), "FLOAT64"), Ok(Value::Float64(0.125)));
        assert_eq!(kept(text("12.345"), "DECIMAL(5, 1)"), Ok(decimal("12.3")));
        let near = "0.5".to_owned() + &"0".repeat(45) + "1";
        assert_eq!(kept(text(&near), "DECIMAL"), Ok(decimal("0.5")));
        assert_eq!(kept(text(&near), "DECIMAL(5)"), Ok(decimal("1")));
        assert_eq!(kept(text(&near), "INT64"), Err(NotStored::OutOfRange));
        assert_eq!(kept(text("1e3"), "INT64"), Ok(Value::Int64(1000)));
        assert_eq!(kept(text("1e40"), "DECIMAL"), Err(NotStored::OutOfRange));
        assert_eq!(kept(text("1.2.3"), "DECIMAL"), Err(NotStored::Mistyped));
        assert_eq!(kept(Value::Int64(7), "DECIMAL(5, 1)"), Ok(decimal("7")));
        assert_eq!(
            kept(Value::Int64(100_000), "DECIMAL(5, 1)"),
            Err(NotStored::OutOfRange)
        );
        assert_eq!(
            kept(Value::Float64(1e300), "FLOAT32"),
            Err(NotStored::OutOfRange)
        );
    }

    #[test]
    fn an_exact_number_in_a_text_loses_no_digit() {
        let digits = "12345678901234567890.123456";
        assert_eq!(kept(text(digits), "DECIMAL"), Ok(decimal(digits)));
        assert_eq!(
            kept(text(&i64::MAX.to_string()), "INT64"),
            Ok(Value::Int64(i64::MAX))
        );
        assert_eq!(
            kept(text(&u128::MAX.to_string()), "UINT128"),
            Ok(Value::Uint128(u128::MAX))
        );
        let least =
            "-57896044618658097711785492504343953926634992332820282019728792003956564819968";
        let kept = kept(text(least), "INT256");
        assert_eq!(kept.map(|kept| kept.is_numeric()), Ok(true));
    }

    #[test]
    fn a_text_is_counted_in_characters() {
        assert_eq!(kept(text("日本"), "VARCHAR(2)"), Ok(text("日本")));
        assert_eq!(kept(text("日本語"), "VARCHAR(2)"), Err(NotStored::TooLong));
        assert_eq!(kept(text("ab"), "CHAR(3)"), Ok(text("ab")));
        assert_eq!(kept(text("ab"), "CHAR"), Err(NotStored::TooLong));
        assert_eq!(kept(text("a"), "STRING(2, 3)"), Err(NotStored::OutOfRange));
        assert_eq!(kept(text("abcd"), "STRING(2, 3)"), Err(NotStored::TooLong));
        assert_eq!(kept(Value::Int64(1), "STRING"), Err(NotStored::Mistyped));
        assert_eq!(kept(text("a"), "BYTES"), Err(NotStored::Mistyped));
        assert_eq!(
            kept(Value::Bytes(vec![1, 2]), "BYTES(1)"),
            Err(NotStored::TooLong)
        );
        assert_eq!(
            kept(Value::Bytes(vec![1]), "BINARY(2)"),
            Err(NotStored::OutOfRange)
        );
        assert_eq!(
            kept(Value::Bytes(vec![1]), "BINARY"),
            Ok(Value::Bytes(vec![1]))
        );
    }

    #[test]
    fn a_text_spells_a_truth_value_or_none() {
        for yes in ["true", "T", "yes", "on", "1"] {
            assert_eq!(kept(text(yes), "BOOL"), Ok(Value::Bool(true)), "{yes}");
        }
        for no in ["FALSE", "f", "n", "off", " 0 "] {
            assert_eq!(kept(text(no), "BOOL"), Ok(Value::Bool(false)), "{no}");
        }
        assert_eq!(kept(text("maybe"), "BOOL"), Err(NotStored::Mistyped));
        assert_eq!(kept(Value::Int64(1), "BOOL"), Err(NotStored::Mistyped));
    }

    #[test]
    fn a_text_spells_a_date_or_a_time() {
        let all = [
            ("DATE", "1970-01-02", Value::Date(1)),
            ("TIME", "00:00:01", Value::Time(1_000_000_000)),
            ("LOCAL TIME", "00:00:01", Value::LocalTime(1_000_000_000)),
            (
                "ZONED TIME",
                "00:00:01+01:00",
                Value::ZonedTime(1_000_000_000, 3600),
            ),
            (
                "DATETIME",
                "1970-01-01T01:00:01+01:00",
                Value::DateTime(1, 0),
            ),
            (
                "LOCAL DATETIME",
                "1970-01-01 00:00:01.5",
                Value::LocalDateTime(1, 500_000_000),
            ),
            (
                "TIMESTAMP",
                "1970-01-01 00:00:01",
                Value::LocalDateTime(1, 0),
            ),
            (
                "ZONED DATETIME",
                "1970-01-01T01:00:01+01:00",
                Value::ZonedDateTime(1, 0, 3600),
            ),
        ];
        for (declared, spelling, value) in all {
            assert_eq!(
                kept(text(spelling), declared),
                Ok(value.clone()),
                "{declared}"
            );
            assert_eq!(kept(value.clone(), declared), Ok(value), "{declared}");
            assert_eq!(
                kept(text("soon"), declared),
                Err(NotStored::Mistyped),
                "{declared}"
            );
            assert_eq!(
                kept(Value::Int64(1), declared),
                Err(NotStored::Mistyped),
                "{declared}"
            );
        }
    }

    #[test]
    fn an_instant_goes_from_a_zone_to_another_but_not_without_one() {
        let zoned = Value::ZonedDateTime(1, 2, 3600);
        assert_eq!(kept(zoned.clone(), "DATETIME"), Ok(Value::DateTime(1, 2)));
        assert_eq!(
            kept(Value::DateTime(1, 2), "ZONED DATETIME"),
            Ok(Value::ZonedDateTime(1, 2, 0))
        );
        assert_eq!(kept(zoned, "LOCAL DATETIME"), Err(NotStored::Mistyped));
    }

    #[test]
    fn a_text_spells_a_duration() {
        let keep = |value| store(value, &ValueType::Duration);
        let both = Value::Duration(1, 1_000_000_000);
        assert_eq!(keep(text("P1MT1S")), Ok(both.clone()));
        assert_eq!(keep(both.clone()), Ok(both));
        assert_eq!(keep(text("soon")), Err(NotStored::Mistyped));
        assert_eq!(keep(Value::Int64(1)), Err(NotStored::Mistyped));
    }

    #[test]
    fn a_duration_is_of_months_or_of_seconds_where_that_is_declared() {
        let months = "DURATION(YEAR TO MONTH)";
        let seconds = "DURATION(DAY TO SECOND)";
        assert_eq!(
            kept(Value::Duration(1, 0), months),
            Ok(Value::Duration(1, 0))
        );
        assert_eq!(
            kept(Value::Duration(0, 1), months),
            Err(NotStored::OutOfRange)
        );
        assert_eq!(
            kept(Value::Duration(0, 1), seconds),
            Ok(Value::Duration(0, 1))
        );
        assert_eq!(
            kept(Value::Duration(1, 0), seconds),
            Err(NotStored::OutOfRange)
        );
    }

    #[test]
    fn a_null_is_kept_unless_the_type_says_no() {
        assert_eq!(kept(Value::Null, "INT32"), Ok(Value::Null));
        assert_eq!(kept(Value::Null, "INT32 NOT NULL"), Err(NotStored::Null));
        assert_eq!(kept(Value::Int64(1), "INT32 NOT NULL"), Ok(Value::Int32(1)));
    }

    #[test]
    fn what_a_list_or_a_record_holds_is_kept_as_its_own_type() {
        let list = Value::List(vec![Value::Int64(1), Value::Null]);
        let small = Value::List(vec![Value::Int32(1), Value::Null]);
        assert_eq!(kept(list.clone(), "LIST<INT32>"), Ok(small));
        assert_eq!(
            kept(list.clone(), "LIST<INT32 NOT NULL>"),
            Err(NotStored::Null)
        );
        assert_eq!(
            kept(list.clone(), "LIST<INT32>[1]"),
            Err(NotStored::TooLong)
        );
        assert_eq!(
            kept(Value::Int64(1), "LIST<INT32>"),
            Err(NotStored::Mistyped)
        );

        let field = |name: &str, value| (name.to_owned(), value);
        let declared = "RECORD {a INT32, b STRING}";
        let given = Value::Record(vec![field("b", text("x")), field("a", Value::Int64(1))]);
        let told = Value::Record(vec![field("a", Value::Int32(1)), field("b", text("x"))]);
        assert_eq!(kept(given, declared), Ok(told));
        let less = Value::Record(vec![field("a", Value::Int64(1))]);
        let filled = Value::Record(vec![field("a", Value::Int32(1)), field("b", Value::Null)]);
        assert_eq!(kept(less, declared), Ok(filled));
        let more = Value::Record(vec![field("c", Value::Int64(1))]);
        assert_eq!(kept(more, declared), Err(NotStored::Mistyped));
        assert_eq!(kept(list, declared), Err(NotStored::Mistyped));
    }

    #[test]
    fn a_union_keeps_a_value_as_it_is_if_a_member_does() {
        let declared = "INT32 | STRING | INT64";
        assert_eq!(kept(text("5"), declared), Ok(text("5")));
        assert_eq!(kept(Value::Int64(5), declared), Ok(Value::Int64(5)));
        assert_eq!(kept(Value::Int8(5), declared), Ok(Value::Int32(5)));
        assert_eq!(kept(Value::Bool(true), declared), Err(NotStored::Mistyped));
        assert_eq!(
            kept(Value::Int128(i128::MAX), declared),
            Err(NotStored::OutOfRange)
        );
    }

    #[test]
    fn what_no_value_is_kept_as_keeps_none() {
        let any = parse_value_type("ANY").expect("a type");
        assert_eq!(store(Value::Int64(1), &any), Ok(Value::Int64(1)));
        for declared in [
            "PATH",
            "NODE",
            "LIST<EDGE>",
            "NOTHING",
            "RECORD {a PATH}",
            "PATH NOT NULL",
        ] {
            let declared = parse_value_type(declared).expect("a type");
            assert!(!is_storable(&declared), "{declared:?}");
        }
        assert_eq!(
            store(Value::Int64(1), &ValueType::Path),
            Err(NotStored::Mistyped)
        );
    }

    #[test]
    fn a_cause_says_what_it_is() {
        assert_eq!(NotStored::TooLong.to_string(), "too long for the type");
    }
}
