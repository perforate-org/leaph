//! A span of time as PostgreSQL writes it: `1 year 2 mons 3 days 04:05:06`.
//!
//! It is months and nanoseconds, as [`leaph_gql::Value::Duration`] has it: a day is 24 hours.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, ValueType};

const SECOND: i64 = 1_000_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// `months` and `nanos` in words, down to a microsecond.
#[must_use]
pub fn write(months: i32, nanos: i64) -> String {
    let mut parts = Vec::new();
    let mut part = |count: i64, unit: &str| {
        if count != 0 {
            let plural = if count == 1 { "" } else { "s" };
            parts.push(format!("{count} {unit}{plural}"));
        }
    };
    let months = i64::from(months);
    part(months.wrapping_div(12), "year");
    part(months.wrapping_rem(12), "mon");
    part(nanos.wrapping_div(DAY), "day");
    let time = nanos.wrapping_rem(DAY);
    if time != 0 || parts.is_empty() {
        let sign = if time < 0 { "-" } else { "" };
        let time = time.unsigned_abs();
        let micros = time.div_euclid(1000);
        let (seconds, micros) = (micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000));
        let (minutes, seconds) = (seconds.div_euclid(60), seconds.rem_euclid(60));
        let (hours, minutes) = (minutes.div_euclid(60), minutes.rem_euclid(60));
        let fraction = if micros == 0 {
            String::new()
        } else {
            format!(".{micros:06}").trim_end_matches('0').to_owned()
        };
        parts.push(format!(
            "{sign}{hours:02}:{minutes:02}:{seconds:02}{fraction}"
        ));
    }
    parts.join(" ")
}

/// The months and nanoseconds that `spelt` says in such words, or `None` where it says none.
#[must_use]
pub fn read(spelt: &str) -> Option<(i32, i64)> {
    let (mut months, mut nanos) = (0_i32, 0_i64);
    let mut words = spelt.split_ascii_whitespace().peekable();
    let _some = words.peek()?;
    while let Some(word) = words.next() {
        if word.contains(':') {
            nanos = nanos.checked_add(clock(word)?)?;
            continue;
        }
        let unit = words.next()?.to_ascii_lowercase();
        let one = match unit.as_str() {
            "ms" | "us" => unit.as_str(),
            unit => unit.trim_end_matches('s'),
        };
        let (of_months, of_nanos) = match one {
            "year" | "yr" | "y" => (12, 0),
            "month" | "mon" => (1, 0),
            "week" | "w" => (0, DAY.checked_mul(7)?),
            "day" | "d" => (0, DAY),
            "hour" | "hr" | "h" => (0, HOUR),
            "minute" | "min" | "m" => (0, MINUTE),
            "second" | "sec" | "" => (0, SECOND),
            "millisecond" | "msec" | "ms" => (0, 1_000_000),
            "microsecond" | "usec" | "us" => (0, 1000),
            _ => return None,
        };
        if of_months > 0 {
            months = months.checked_add(word.parse::<i32>().ok()?.checked_mul(of_months)?)?;
        } else {
            nanos = nanos.checked_add(times(word, of_nanos)?)?;
        }
    }
    Some((months, nanos))
}

/// The interval that `literal` says as a value of type `target`, if it is a text in such words and
/// that is one. GQL reads others.
pub(crate) fn of_literal(literal: &Value, target: &ValueType) -> Option<Value> {
    let (Value::Text(spelt), ValueType::Duration) = (literal, target) else {
        return None;
    };
    read(spelt).map(|(months, nanos)| Value::Duration(months, nanos))
}

/// `value`, or the interval that it says as a `target`, as [`of_literal`] has it.
pub(crate) fn said(value: Expr, target: &ValueType) -> Expr {
    let ExprKind::Literal(literal) = &value.kind else {
        return value;
    };
    match of_literal(literal, target) {
        Some(interval) => Expr::new(ExprKind::Literal(interval)),
        None => value,
    }
}

/// `[+-]HH:MM[:SS[.fraction]]`.
fn clock(word: &str) -> Option<i64> {
    let ahead = (1, word.strip_prefix('+').unwrap_or(word));
    let (sign, word) = word.strip_prefix('-').map_or(ahead, |rest| (-1, rest));
    let mut parts = word.split(':');
    let hours = natural(parts.next()?)?.checked_mul(HOUR)?;
    let minutes = natural(parts.next()?)?.checked_mul(MINUTE)?;
    let seconds = parts.next().map_or(Some(0), |part| times(part, SECOND))?;
    if parts.next().is_some() || seconds < 0 {
        return None;
    }
    let all = hours.checked_add(minutes)?.checked_add(seconds)?;
    all.checked_mul(sign)
}

fn natural(digits: &str) -> Option<i64> {
    digits.parse::<u32>().ok().map(i64::from)
}

/// `count`, which may have a fraction, of `unit` nanoseconds.
fn times(count: &str, unit: i64) -> Option<i64> {
    let (whole, fraction) = count.split_once('.').unwrap_or((count, ""));
    let sign = if whole.starts_with('-') { -1 } else { 1 };
    let all = whole.parse::<i64>().ok()?.checked_mul(unit)?;
    let mut rest = 0_i64;
    let mut of = unit;
    for digit in fraction.chars() {
        of = of.checked_div(10)?;
        rest = rest.checked_add(i64::from(digit.to_digit(10)?).checked_mul(of)?)?;
    }
    all.checked_add(rest.checked_mul(sign)?)
}

#[cfg(test)]
mod tests {
    use super::{DAY, HOUR, MINUTE, SECOND, read, write};

    #[test]
    fn a_span_is_written_in_words_and_read_back() {
        for (spelt, months, nanos) in [
            ("00:00:00", 0, 0),
            (
                "1 year 2 mons 3 days 04:05:06",
                14,
                3 * DAY + 4 * HOUR + 5 * MINUTE + 6 * SECOND,
            ),
            ("-1 mons", -1, 0),
            ("1 day", 0, DAY),
            ("-00:00:01.5", 0, -1_500_000_000),
            ("-2 days -03:00:00", 0, -2 * DAY - 3 * HOUR),
            ("00:00:00.000001", 0, 1000),
        ] {
            assert_eq!(write(months, nanos), spelt);
            assert_eq!(read(spelt), Some((months, nanos)), "{spelt}");
        }
    }

    #[test]
    fn other_words_are_read_as_well() {
        let day = 0;
        for (spelt, nanos) in [
            ("1 days 3600 seconds", DAY + HOUR),
            ("2 weeks", 14 * DAY),
            ("1.5 hours", HOUR + 30 * MINUTE),
            ("-0.5 s", -500_000_000),
            ("3 min 4 sec 5 ms 6 us", 3 * MINUTE + 4 * SECOND + 5_006_000),
            ("+01:02", HOUR + 2 * MINUTE),
        ] {
            assert_eq!(read(spelt), Some((day, nanos)), "{spelt}");
        }
        for spelt in [
            "",
            "1",
            "1 parsec",
            "x days",
            "1:2:3:4",
            "1:2:-3",
            "1.5 years",
            "1.x h",
        ] {
            assert_eq!(read(spelt), None, "{spelt}");
        }
    }
}
