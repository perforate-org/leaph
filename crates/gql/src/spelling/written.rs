//! Values as the texts that PostgreSQL writes for them.

use std::fmt::Write as _;

use super::IntervalStyle;
use crate::Value;
use crate::value::temporal::{days_to_ymd, format_date, format_time};

/// The clock that a moment is told by.
#[derive(Clone, Copy)]
enum Clock {
    Utc,
    /// The one that is ahead of UTC as the moment says.
    Own,
}

/// `value` as PostgreSQL writes it: a truth value is `t`, a timestamp has a space before its time
/// and one with a zone is told in UTC, down to a microsecond, and an array is in braces.
///
/// There is no text for a record, a path or what an extension has.
#[must_use]
pub fn write(value: &Value) -> Option<String> {
    by(Clock::Utc, value)
}

/// `value` as [`write()`] has it, but with each moment told by a clock that is ahead of UTC as it
/// says.
#[must_use]
pub fn write_on_clock(value: &Value) -> Option<String> {
    by(Clock::Own, value)
}

/// `value`, whose moments are told by `clock`.
fn by(clock: Clock, value: &Value) -> Option<String> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the rest are numbers and texts, which are written as they are shown"
    )]
    Some(match value {
        Value::Record(_) | Value::Path(_) | Value::Extension(_) => return None,
        Value::List(entries) => array(clock, entries)?,
        Value::Bool(is) => String::from(if *is { "t" } else { "f" }),
        Value::Float32(number) => float(f64::from(*number), 1e6, &number.to_string()),
        Value::Float64(number) => float(*number, 1e15, &number.to_string()),
        Value::Bytes(bytes) => bytes.iter().fold(String::from("\\x"), |mut hex, byte| {
            // Writing to a text does not fail.
            let _written = write!(hex, "{byte:02x}");
            hex
        }),
        Value::Date(days) => dated(*days, |date| date),
        Value::Time(nanos) | Value::LocalTime(nanos) => time(*nanos),
        Value::ZonedTime(nanos, offset) => format!("{}{}", time(*nanos), write_offset(*offset)),
        Value::LocalDateTime(seconds, nanos) => instant(*seconds, *nanos, ""),
        Value::ZonedDateTime(seconds, nanos, ahead) if matches!(clock, Clock::Own) => {
            let local = seconds.saturating_add(i64::from(*ahead));
            instant(local, *nanos, &write_offset(*ahead))
        }
        Value::DateTime(seconds, nanos) | Value::ZonedDateTime(seconds, nanos, _) => {
            instant(*seconds, *nanos, "+00")
        }
        Value::Duration(months, nanos) => IntervalStyle::Postgres.write(*months, *nanos),
        value => value.to_string(),
    })
}

/// `entries` in braces, whose moments are told by `clock`.
fn array(clock: Clock, entries: &[Value]) -> Option<String> {
    let entries = entries.iter().map(|entry| match entry {
        Value::Null => Some(String::from("NULL")),
        Value::List(inner) => array(clock, inner),
        entry => by(clock, entry).map(|entry| quoted(&entry)),
    });
    let entries = entries.collect::<Option<Vec<_>>>()?;
    Some(format!("{{{}}}", entries.join(",")))
}

/// An entry of an array in quotes, if it wants any.
fn quoted(entry: &str) -> String {
    let is_plain = |letter: char| {
        !letter.is_whitespace() && !matches!(letter, '{' | '}' | ',' | '"' | '\\' | '\u{b}')
    };
    let is_bare = !entry.is_empty() && entry.chars().all(is_plain);
    if is_bare && !entry.eq_ignore_ascii_case("null") {
        return entry.to_owned();
    }
    let mut quoted = String::from("\"");
    for letter in entry.chars() {
        if matches!(letter, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(letter);
    }
    quoted.push('"');
    quoted
}

/// `number`, which is `shown` in full, with an exponent where it is small or `large`.
fn float(number: f64, large: f64, shown: &str) -> String {
    let size = number.abs();
    if number.is_nan() {
        return String::from("NaN");
    }
    if number.is_infinite() {
        let sign = if number < 0.0 { "-" } else { "" };
        return format!("{sign}Infinity");
    }
    if size == 0.0 || (1e-4..large).contains(&size) {
        return shown.to_owned();
    }
    let shortest = shown.parse::<f64>().unwrap_or(number);
    let short = format!("{shortest:e}");
    let (digits, exponent) = short.split_once('e').unwrap_or((&short, "0"));
    let (sign, exponent) = exponent
        .strip_prefix('-')
        .map_or(('+', exponent), |exponent| ('-', exponent));
    format!("{digits}e{sign}{exponent:0>2}")
}

/// A time of the day, down to a microsecond.
fn time(nanos: u64) -> String {
    format_time(nanos.saturating_sub(nanos.rem_euclid(1000)))
}

/// Days since 1970 as a date with what `more` puts after it. The years before the first are counted
/// back from it, and there is none that is 0.
fn dated(days: i32, more: impl FnOnce(String) -> String) -> String {
    let (year, month, day) = days_to_ymd(days);
    if year > 0 {
        return more(format_date(days));
    }
    let year = 1_i32.saturating_sub(year);
    more(format!("{year:04}-{month:02}-{day:02}")) + " BC"
}

/// Seconds since 1970 as a date and a time, which `zone` follows.
fn instant(seconds: i64, nanos: u32, zone: &str) -> String {
    const DAY: i64 = 86_400;
    let of_day = u64::try_from(seconds.rem_euclid(DAY)).unwrap_or(0);
    let days = i32::try_from(seconds.div_euclid(DAY)).unwrap_or(i32::MAX);
    let nanos = of_day
        .saturating_mul(1_000_000_000)
        .saturating_add(nanos.into());
    dated(days, |date| format!("{date} {}{zone}", time(nanos)))
}

/// How far ahead of UTC a clock is, by so many seconds, with no more parts than it needs.
#[must_use]
pub fn write_offset(offset: i32) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let seconds = offset.unsigned_abs();
    let (minutes, seconds) = (seconds.div_euclid(60), seconds.rem_euclid(60));
    let (hours, minutes) = (minutes.div_euclid(60), minutes.rem_euclid(60));
    match (minutes, seconds) {
        (0, 0) => format!("{sign}{hours:02}"),
        (_, 0) => format!("{sign}{hours:02}:{minutes:02}"),
        _ => format!("{sign}{hours:02}:{minutes:02}:{seconds:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{write, write_on_clock};
    use crate::Value;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn a_value_is_written_as_postgresql_has_it() {
        for (value, spelt) in [
            (Value::Bool(true), "t"),
            (Value::Bool(false), "f"),
            (Value::Int64(-5), "-5"),
            (Value::Float64(1.5), "1.5"),
            (Value::Float64(0.0), "0"),
            (Value::Float64(1e20), "1e+20"),
            (Value::Float64(1e15), "1e+15"),
            (Value::Float64(123_456_789_012_345.0), "123456789012345"),
            (Value::Float64(-1.25e-7), "-1.25e-07"),
            (Value::Float64(0.0001), "0.0001"),
            (Value::Float64(0.000_01), "1e-05"),
            (Value::Float64(f64::NAN), "NaN"),
            (Value::Float64(f64::INFINITY), "Infinity"),
            (Value::Float64(f64::NEG_INFINITY), "-Infinity"),
            (Value::Float32(0.1), "0.1"),
            (Value::Float32(1e20), "1e+20"),
            (Value::Float32(1_234_567.0), "1.234567e+06"),
            (Value::Float32(999_999.0), "999999"),
            (Value::Bytes(vec![1, 255]), "\\x01ff"),
            (Value::Date(0), "1970-01-01"),
            (Value::Date(-719_162), "0001-01-01"),
            (Value::Date(-719_163), "0001-12-31 BC"),
            (
                Value::DateTime(-719_163 * 86_400, 0),
                "0001-12-31 00:00:00+00 BC",
            ),
            (Value::LocalTime(1_500), "00:00:00.000001"),
            (Value::ZonedTime(0, 32_400), "00:00:00+09"),
            (Value::ZonedTime(0, -12_600), "00:00:00-03:30"),
            (Value::LocalDateTime(-1, 0), "1969-12-31 23:59:59"),
            (Value::ZonedDateTime(1, 0, 3_600), "1970-01-01 00:00:01+00"),
            (Value::DateTime(1, 0), "1970-01-01 00:00:01+00"),
            (Value::Duration(14, 1_000_000_000), "1 year 2 mons 00:00:01"),
            (text("a"), "a"),
        ] {
            assert_eq!(write(&value).as_deref(), Some(spelt), "{value:?}");
        }
        assert_eq!(write(&Value::Record(Vec::new())), None);
    }

    #[test]
    fn a_moment_is_told_by_its_own_clock() {
        for (seconds, offset, spelt) in [
            (1, 32_400, "1970-01-01 09:00:01+09"),
            (1, -12_600, "1969-12-31 20:30:01-03:30"),
            (0, 33_539, "1970-01-01 09:18:59+09:18:59"),
            (0, 3_601, "1970-01-01 01:00:01+01:00:01"),
            (0, 0, "1970-01-01 00:00:00+00"),
            (-719_163 * 86_400, 60, "0001-12-31 00:01:00+00:01 BC"),
        ] {
            let moment = Value::ZonedDateTime(seconds, 0, offset);
            assert_eq!(write_on_clock(&moment).as_deref(), Some(spelt));
        }
        let date = write_on_clock(&Value::Date(0));
        assert_eq!(date.as_deref(), Some("1970-01-01"));
        let all = Value::List(vec![Value::ZonedDateTime(0, 0, 3_600), Value::Null]);
        let nested = Value::List(vec![all]);
        for (told, wanted) in [
            (
                write_on_clock(&nested),
                "{{\"1970-01-01 01:00:00+01\",NULL}}",
            ),
            (write(&nested), "{{\"1970-01-01 00:00:00+00\",NULL}}"),
        ] {
            assert_eq!(told.as_deref(), Some(wanted));
        }
    }

    #[test]
    fn an_array_quotes_the_entries_that_want_it() {
        let all = [
            text("a"),
            text("b c"),
            text(""),
            text("NULL"),
            text("x@y.z"),
            text("\"\\{"),
        ];
        let mut all = all.to_vec();
        all.push(Value::Null);
        let spelt = "{a,\"b c\",\"\",\"NULL\",x@y.z,\"\\\"\\\\{\",NULL}";
        assert_eq!(write(&Value::List(all)).as_deref(), Some(spelt));
        let one = |number| Value::List(vec![Value::Int64(number)]);
        let nested = Value::List(vec![one(1), one(2)]);
        assert_eq!(write(&nested).as_deref(), Some("{{1},{2}}"));
        assert_eq!(write(&Value::List(Vec::new())).as_deref(), Some("{}"));
        let of_records = Value::List(vec![Value::Record(Vec::new())]);
        assert_eq!(write(&of_records), None);
    }
}
