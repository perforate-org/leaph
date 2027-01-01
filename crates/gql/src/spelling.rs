//! Values as the texts that PostgreSQL writes and reads, where GQL has others.
//!
//! PostgreSQL gives a quoted literal, like a parameter that comes as a text, the type of what it
//! is used with, and each type reads it its own way: `{a,"b c"}` is an array, `1 day 02:00` an
//! interval, `\x01ff` bytes and `2026-01-02` also a timestamp.

mod array;
mod clock;
mod interval;
mod kind;
mod number;
mod unescaped;
mod written;

use crate::Value;
use crate::ast::ValueType;
use crate::type_check::types::{is_decimal_vt, is_integer_vt};

pub use array::as_deep;
pub use clock::says_zone;
pub use interval::IntervalStyle;
pub use kind::Kind;
pub use unescaped::unescape;
pub use written::{write, write_offset, write_on_clock};

/// What `spelt` says as a `declared` in words that only PostgreSQL has, if it is in such.
///
/// It is a value for a `CAST` or a store assignment to `declared` to go on with, and not always
/// one of that type yet: the entries of an array are texts, or arrays as [`as_deep`] tells, and a
/// timestamp is a text that GQL reads.
#[must_use]
pub fn read(spelt: &str, declared: &ValueType) -> Option<Value> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "GQL reads the texts of the other types as PostgreSQL does"
    )]
    match declared {
        ValueType::NotNull(inner) => read(spelt, inner),
        ValueType::Duration => {
            interval::read(spelt).map(|(months, nanos)| Value::Duration(months, nanos))
        }
        ValueType::Bytes { .. } | ValueType::Binary { .. } | ValueType::Varbinary { .. } => {
            bytes(spelt).map(Value::Bytes)
        }
        ValueType::List { element_type, .. } => array::read(spelt, element_type),
        ValueType::Date
        | ValueType::Time
        | ValueType::LocalTime { .. }
        | ValueType::ZonedTime { .. }
        | ValueType::DateTime
        | ValueType::LocalDateTime { .. }
        | ValueType::ZonedDateTime { .. }
        | ValueType::Timestamp => clock::read(spelt, declared).map(Value::Text),
        declared if is_integer_vt(declared) || is_decimal_vt(declared) => {
            number::read(spelt).map(Value::Text)
        }
        _ => None,
    }
}

/// Bytes as `\x` and their hexadecimal digits, or as letters in which `\` begins three octal
/// digits or is written twice.
fn bytes(spelt: &str) -> Option<Vec<u8>> {
    let Some(digits) = spelt.strip_prefix("\\x") else {
        return escaped(spelt.as_bytes());
    };
    let (pairs, rest) = digits.as_bytes().as_chunks::<2>();
    let byte = |pair: &[u8; 2]| {
        let is_hex = pair.iter().all(u8::is_ascii_hexdigit);
        let pair = std::str::from_utf8(pair).ok().filter(|_| is_hex)?;
        u8::from_str_radix(pair, 16).ok()
    };
    let bytes = pairs.iter().map(byte).collect::<Option<_>>()?;
    rest.is_empty().then_some(bytes)
}

fn escaped(mut spelt: &[u8]) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    loop {
        let (byte, length) = match spelt {
            [] => return Some(bytes),
            [b'\\', b'\\', ..] => (b'\\', 2),
            [b'\\', digits @ ..] => {
                let octal = std::str::from_utf8(digits.get(..3)?).ok()?;
                let is_octal = octal.bytes().all(|digit| digit.is_ascii_digit());
                let octal = is_octal.then_some(octal)?;
                (u8::from_str_radix(octal, 8).ok()?, 4)
            }
            [byte, ..] => (*byte, 1),
        };
        bytes.push(byte);
        spelt = spelt.get(length..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::bytes;

    #[test]
    fn bytes_are_read_from_digits_or_letters() {
        for (spelt, read) in [
            ("\\x", Some(&[][..])),
            ("\\x01fF", Some(&[1, 255])),
            ("", Some(&[])),
            ("a\\\\b\\001\\377", Some(b"a\\b\x01\xff")),
            ("\\x1", None),
            ("\\x+1", None),
            ("\\xzz", None),
            ("\\", None),
            ("\\12", None),
            ("\\+12", None),
            ("\\777", None),
        ] {
            assert_eq!(bytes(spelt).as_deref(), read, "{spelt}");
        }
    }
}
