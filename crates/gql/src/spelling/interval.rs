//! A span of time as PostgreSQL writes it: `1 year 2 mons 3 days 04:05:06`.
//!
//! It is months and nanoseconds, as [`crate::Value::Duration`] has it: a day is 24 hours.

const SECOND: i64 = 1_000_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// `months` and `nanos` in words, down to a microsecond.
pub(super) fn write(months: i32, nanos: i64) -> String {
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
///
/// A number may stand beside its unit, `2h`. One without is of days before a time of day, and else
/// of seconds if it is the last. `1-2` is a year and two months, and `ago` turns all of it.
pub(super) fn read(spelt: &str) -> Option<(i32, i64)> {
    let spelt = spelt.trim().to_ascii_lowercase();
    if let Some(said) = spelt.strip_prefix('p') {
        return standard(said);
    }
    let spelt = spelt.strip_prefix('@').unwrap_or(&spelt);
    let words = spelt.split(|letter: char| letter.is_ascii_whitespace() || letter == ',');
    let mut words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    let is_ago = words.pop_if(|last| *last == "ago").is_some();
    let mut words = words.into_iter().peekable();
    let _some = words.peek()?;
    let (mut months, mut nanos) = (0_i32, 0_i64);
    while let Some(word) = words.next() {
        let (more, longer) = if word.contains(':') {
            (0, clock(word)?)
        } else if let Some(months) = years(word) {
            (months, 0)
        } else {
            let end = word.find(|letter: char| letter.is_ascii_alphabetic());
            let (count, beside) = word.split_at_checked(end.unwrap_or(word.len()))?;
            let unit = if beside.is_empty() {
                match words.peek() {
                    None => "s",
                    Some(next) if next.contains(':') => "d",
                    Some(_) => words.next()?,
                }
            } else {
                beside
            };
            unit_of(unit)?.times(count)?
        };
        months = months.checked_add(more)?;
        nanos = nanos.checked_add(longer)?;
    }
    if is_ago {
        return Some((months.checked_neg()?, nanos.checked_neg()?));
    }
    Some((months, nanos))
}

/// What follows the `P` of ISO 8601 in a spelling that GQL does not read: `2W`, or
/// `0001-02-03T04:05:06`.
fn standard(said: &str) -> Option<(i32, i64)> {
    if let Some(weeks) = said.strip_suffix('w') {
        return Some((0, times(weeks, DAY.checked_mul(7)?)?));
    }
    let (date, time) = said.split_once('t')?;
    let (date, days) = date.rsplit_once('-')?;
    let days = times(days, DAY)?;
    Some((years(date)?, days.checked_add(clock(time)?)?))
}

/// The months of `[+-]years-months`.
fn years(word: &str) -> Option<i32> {
    let (sign, word) = signed(word);
    let (years, months) = word.split_once('-')?;
    let (years, months) = (natural(years)?, natural(months)?);
    let months = years.checked_mul(12)?.checked_add(months)?;
    i32::try_from(months.checked_mul(sign)?).ok()
}

/// What a count is of.
#[derive(Clone, Copy)]
enum Unit {
    /// So many months.
    Months(i32),
    /// So many nanoseconds.
    Nanos(i64),
}

/// The unit that `word` names, in lower case.
fn unit_of(word: &str) -> Option<Unit> {
    let one = match word {
        "ms" | "us" | "s" => word,
        word => word.strip_suffix('s').unwrap_or(word),
    };
    Some(match one {
        "millennium" | "millennia" | "mil" => Unit::Months(12_000),
        "century" | "centurie" | "cent" | "c" => Unit::Months(1200),
        "decade" | "dec" => Unit::Months(120),
        "year" | "yr" | "y" => Unit::Months(12),
        "month" | "mon" => Unit::Months(1),
        "week" | "w" => Unit::Nanos(DAY.checked_mul(7)?),
        "day" | "d" => Unit::Nanos(DAY),
        "hour" | "hr" | "h" => Unit::Nanos(HOUR),
        "minute" | "min" | "m" => Unit::Nanos(MINUTE),
        "second" | "sec" | "s" => Unit::Nanos(SECOND),
        "millisecond" | "msecond" | "msec" | "ms" => Unit::Nanos(1_000_000),
        "microsecond" | "usecond" | "usec" | "us" => Unit::Nanos(1000),
        _ => return None,
    })
}

impl Unit {
    /// The months and nanoseconds of `count` of it. The fraction of a year is of whole months, and
    /// that of a month is of 30 days.
    fn times(self, count: &str) -> Option<(i32, i64)> {
        let months = match self {
            Self::Nanos(nanos) => return Some((0, times(count, nanos)?)),
            Self::Months(months) => months,
        };
        let days = times(count, DAY.checked_mul(30)?.checked_mul(i64::from(months))?);
        let Some(all) = days else {
            // More than there are nanoseconds for is of no fraction.
            return Some((count.parse::<i32>().ok()?.checked_mul(months)?, 0));
        };
        let month = DAY.checked_mul(30)?;
        let whole = all.checked_div(month)?;
        let rest = all.checked_rem(month)?;
        if months == 1 {
            return Some((i32::try_from(whole).ok()?, rest));
        }
        let half = month.checked_div(2)?;
        let more = if rest.abs() >= half { rest.signum() } else { 0 };
        Some((i32::try_from(whole.checked_add(more)?).ok()?, 0))
    }
}

/// The sign that `word` begins with, 1 or -1, and what follows it.
fn signed(word: &str) -> (i64, &str) {
    let ahead = (1, word.strip_prefix('+').unwrap_or(word));
    word.strip_prefix('-').map_or(ahead, |rest| (-1, rest))
}

/// `[+-]HH:MM[:SS[.fraction]]`.
fn clock(word: &str) -> Option<i64> {
    let (sign, word) = signed(word);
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
            ("12", 12 * SECOND),
            ("-1.5", -1_500_000_000),
            ("1 day 5", DAY + 5 * SECOND),
            ("1 12:00", DAY + 12 * HOUR),
            ("1d 2H 3m 4s", DAY + 2 * HOUR + 3 * MINUTE + 4 * SECOND),
            ("1 day, 2 hours", DAY + 2 * HOUR),
            ("@ 1 week ago", -7 * DAY),
            ("1 day -2 hours ago", 2 * HOUR - DAY),
            ("P2W", 14 * DAY),
        ] {
            assert_eq!(read(spelt), Some((day, nanos)), "{spelt}");
        }
        for (spelt, months, nanos) in [
            ("1-2", 14, 0),
            ("P0001-02-03T04:05", 14, 3 * DAY + 4 * HOUR + 5 * MINUTE),
            ("-1-2 3 4:05", -14, 3 * DAY + 4 * HOUR + 5 * MINUTE),
            ("1 decade 1 century", 1320, 0),
            ("1.5 years", 18, 0),
            ("1.04 years", 12, 0),
            ("-1.5 years ago", 18, 0),
            ("1.5 months", 1, 15 * DAY),
            ("-0.5 mon", 0, -15 * DAY),
            ("2 mons 1 y", 14, 0),
            ("178000000 years", 2_136_000_000, 0),
        ] {
            assert_eq!(read(spelt), Some((months, nanos)), "{spelt}");
        }
        for spelt in [
            "",
            "@",
            "ago",
            "1 ago day",
            "1 2 days",
            "1e3 days",
            "days",
            "1--2",
            "300000000 years",
            "1 parsec",
            "x days",
            "1:2:3:4",
            "1:2:-3",
            "1.x h",
        ] {
            assert_eq!(read(spelt), None, "{spelt}");
        }
    }
}
