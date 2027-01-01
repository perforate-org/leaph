//! The forms of ISO 8601 that a cast does not read: without signs between the digits, with less
//! than all parts, or by weeks. Each gives nothing for a text that is none of its forms, which is
//! then left to the cast.

use leaph_gql::Value;
use leaph_gql::value::temporal::{parse_date, parse_duration, ymd_to_days};

use super::calendar::{of_week, of_year};
use super::fields::Lasting;
use crate::postgres::zone::Zone;

const SECOND: u64 = 1_000_000_000;

/// The day that `text` says: `2015-07-21`, `20150721`, `2015-07`, `201507`, `2015`, `2015-W30-2`,
/// `2015W302`, `2015-W30`, `2015W30`, `2015-202` or `2015202`.
pub(super) fn date(text: &str) -> Option<i32> {
    if text.starts_with('-') {
        return parse_date(text);
    }
    let (year, rest) = text.split_at_checked(4)?;
    let year = number(year)?;
    let rest = rest.strip_prefix('-').unwrap_or(rest);
    if let Some(week) = rest.strip_prefix('W') {
        let (week, day) = week.split_at_checked(2)?;
        let day = day.strip_prefix('-').unwrap_or(day);
        let day = if day.is_empty() { Some(1) } else { digit(day) };
        return of_week(year, number(week)?, day?);
    }
    let month_and_day = rest.split_once('-').or_else(|| rest.split_at_checked(2));
    match (rest.len(), month_and_day) {
        (0, _) => ymd_to_days(year, 1, 1),
        (3, _) => of_year(year, number(rest)?),
        (2, _) => ymd_to_days(year, number(rest)?, 1),
        (4 | 5, Some((month, day))) if month.len() == 2 && day.len() == 2 => {
            ymd_to_days(year, number(month)?, number(day)?)
        }
        _ => None,
    }
}

/// The nanoseconds since midnight that `text` says, and its zone, if it has one: `21:40:32.142`,
/// `214032`, `21:40`, `2140` or `21`, each perhaps with an [offset], with the name of a zone in
/// brackets, or with both, of which the offset counts.
pub(super) fn time(text: &str) -> Option<(u64, Option<Zone>)> {
    let (text, name) = match text.strip_suffix(']') {
        Some(text) => {
            let (text, name) = text.split_once('[')?;
            (text, Some(name))
        }
        None => (text, None),
    };
    let (text, ahead) = match text.find(['Z', 'z', '+', '-']) {
        Some(at) => {
            let (text, ahead) = text.split_at_checked(at)?;
            (text, Some(offset(ahead)?))
        }
        None => (text, None),
    };
    let zone = match (ahead, name) {
        (Some(ahead), _) => Some(Zone::Fixed(ahead)),
        (None, Some(name)) => Some(Zone::iana(name)?),
        (None, None) => None,
    };
    let (whole, fraction) = match text.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (text, None),
    };
    let [hour, minute, second] = clock(whole)?;
    let nanos = match fraction {
        // A part of a second of none is none.
        Some(_) if whole.len() < 6 => return None,
        Some(digits) => u64::from(nanos(digits)?),
        None => 0,
    };
    let is_there = hour < 24 && minute < 60 && second < 60;
    let seconds = hour * 3_600 + minute * 60 + second;
    is_there.then_some((seconds * SECOND + nanos, zone))
}

/// The seconds that a clock is ahead of UTC that `text` says to be `+01:00`, `+0100`, `+01`,
/// `+01:00:30` or `Z`.
pub(super) fn offset(text: &str) -> Option<i64> {
    let (sign, clock_ahead) = match text.split_at_checked(1)? {
        ("Z" | "z", "") => return Some(0),
        ("+", rest) => (1, rest),
        ("-", rest) => (-1, rest),
        _ => return None,
    };
    let [hour, minute, second] = clock(clock_ahead)?;
    let is_there = hour <= 18 && minute < 60 && second < 60;
    let seconds = i64::try_from(hour * 3_600 + minute * 60 + second).ok()?;
    is_there.then_some(sign * seconds)
}

/// The hour and, if they are there, the minute and the second, each of two digits with `:` between
/// all of them or none.
fn clock(text: &str) -> Option<[u64; 3]> {
    let has_signs = text.contains(':');
    let mut parts = [0; 3];
    let mut rest = text;
    for (at, part) in parts.iter_mut().enumerate() {
        if rest.is_empty() && at > 0 {
            break;
        }
        if at > 0 && has_signs {
            rest = rest.strip_prefix(':')?;
        }
        let (own, after) = rest.split_at_checked(2)?;
        *part = number(own)?;
        rest = after;
    }
    rest.is_empty().then_some(parts)
}

/// The duration that `text` says: `P1Y2M3W4DT5H6M7.8S`, where each part may have a fraction, or
/// `P2012-02-02T14:37:21.545`.
pub(super) fn duration(text: &str) -> Option<(i32, i64)> {
    if let Some(duration) = parse_duration(text) {
        return Some(duration);
    }
    let text = text.strip_prefix('P')?;
    let (days, clock_part) = text.split_once('T').unwrap_or((text, ""));
    let mut lasting = Lasting::default();
    if let Some((year, rest)) = days.split_once('-').filter(|(year, _)| year.len() == 4) {
        let (month, day) = rest.split_once('-')?;
        for (count, months) in [(year, 12), (month, 1)] {
            lasting.add_months((number(count)?, 1), months).ok()?;
        }
        lasting
            .add_nanos((number(day)?, 1), 86_400_000_000_000)
            .ok()?;
        if !clock_part.is_empty() {
            let (nanos, None) = time(clock_part)? else {
                return None;
            };
            lasting.add_nanos((i128::from(nanos), 1), 1).ok()?;
        }
    } else {
        let days_units = [('Y', Unit::Months(12)), ('M', Unit::Months(1))];
        let days_units = days_units.into_iter().chain([
            ('W', Unit::Nanos(604_800_000_000_000)),
            ('D', Unit::Nanos(86_400_000_000_000)),
        ]);
        add(&mut lasting, days, &days_units.collect::<Vec<_>>())?;
        let clock_units = [
            ('H', Unit::Nanos(3_600_000_000_000)),
            ('M', Unit::Nanos(60_000_000_000)),
            ('S', Unit::Nanos(1_000_000_000)),
        ];
        add(&mut lasting, clock_part, &clock_units)?;
    }
    let Value::Duration(months, nanos) = lasting.duration().ok()? else {
        return None;
    };
    Some((months, nanos))
}

/// What a letter in a duration counts.
#[derive(Clone, Copy)]
enum Unit {
    Months(i128),
    Nanos(i128),
}

/// Adds what `text` says in `units`.
fn add(lasting: &mut Lasting, text: &str, units: &[(char, Unit)]) -> Option<()> {
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(|letter: char| letter.is_ascii_alphabetic())?;
        let (count, after) = rest.split_at_checked(end)?;
        let mut after = after.chars();
        let letter = after.next()?;
        let (_, unit) = units.iter().find(|(own, _)| *own == letter)?;
        let count = decimal(count)?;
        match *unit {
            Unit::Months(months) => lasting.add_months(count, months),
            Unit::Nanos(nanos) => lasting.add_nanos(count, nanos),
        }
        .ok()?;
        rest = after.as_str();
    }
    Some(())
}

/// The decimal number `text` as one integer over another.
fn decimal(text: &str) -> Option<(i128, i128)> {
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, text),
    };
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    if fraction.len() > 9 {
        return None;
    }
    let under = 10_i128.checked_pow(u32::try_from(fraction.len()).ok()?)?;
    let over = number::<i128>(whole)?
        .checked_mul(under)?
        .checked_add(number(fraction)?)?;
    Some((sign * over, under))
}

/// The nanoseconds of the digits after the point.
fn nanos(digits: &str) -> Option<u32> {
    let missing = 9_usize.checked_sub(digits.len())?;
    let scale = 10_u32.checked_pow(u32::try_from(missing).ok()?)?;
    number::<u32>(digits)?.checked_mul(scale)
}

fn digit(text: &str) -> Option<i32> {
    (text.len() == 1).then(|| number(text)).flatten()
}

/// The number that `text`, all digits, is.
fn number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let is_digits = text.bytes().all(|byte| byte.is_ascii_digit());
    is_digits.then(|| text.parse().ok()).flatten()
}
