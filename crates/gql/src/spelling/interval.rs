//! A span of time as PostgreSQL writes it: `1 year 2 mons 3 days 04:05:06`, or in the other ways
//! that a session of it may ask for.
//!
//! It is months and nanoseconds, as [`crate::Value::Duration`] has it: a day is 24 hours.

use std::borrow::Cow;

const SECOND: i64 = 1_000_000_000;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// How a session has spans of time written: what `SET IntervalStyle` says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum IntervalStyle {
    /// `1 year 2 mons 3 days 04:05:06`.
    #[default]
    Postgres,
    /// `@ 1 year 2 mons 3 days 4 hours 5 mins 6 secs`.
    Verbose,
    /// `+1-2 +3 +4:05:06`, or as short as the literals of the standard where those can say it.
    Standard,
    /// `P1Y2M3DT4H5M6S`.
    Iso8601,
}

impl IntervalStyle {
    const NAMED: [(&'static str, Self); 4] = [
        ("postgres", Self::Postgres),
        ("postgres_verbose", Self::Verbose),
        ("sql_standard", Self::Standard),
        ("iso_8601", Self::Iso8601),
    ];

    /// The one called `name`, in any case.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        let mut all = Self::NAMED.into_iter();
        all.find_map(|(called, style)| called.eq_ignore_ascii_case(name).then_some(style))
    }

    /// What `SHOW IntervalStyle` has it called.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Verbose => "postgres_verbose",
            Self::Standard => "sql_standard",
            Self::Iso8601 => "iso_8601",
        }
    }

    /// `months` and `nanos` in this style, down to a microsecond.
    #[must_use]
    pub fn write(self, months: i32, nanos: i64) -> String {
        let parts = Parts::of(months, nanos);
        match self {
            Self::Postgres => parts.in_words(),
            Self::Verbose => parts.in_all_words(),
            Self::Standard => parts.standard(),
            Self::Iso8601 => parts.iso_8601(),
        }
    }

    /// `spelt`, a span of time, with each part of the sign that it has in this style: in that of
    /// the standard a `-` before the first is of all, if no other has a sign.
    #[must_use]
    pub fn signed(self, spelt: &str) -> Cow<'_, str> {
        let mut words = spelt.split_ascii_whitespace();
        let is_of_all = self == Self::Standard
            && words.next().is_some_and(|first| first.starts_with('-'))
            && !words.clone().any(|word| word.starts_with(['+', '-']));
        if !is_of_all {
            return Cow::Borrowed(spelt);
        }
        let first = spelt.split_ascii_whitespace().take(1);
        let mut signed: String = first.collect();
        for word in words {
            let sign = if word.starts_with(|first: char| first.is_ascii_digit()) {
                " -"
            } else {
                " "
            };
            signed.extend([sign, word]);
        }
        Cow::Owned(signed)
    }
}

/// The parts that a span of time is written in. Those of its time of day are of one sign.
struct Parts {
    years: i64,
    months: i64,
    days: i64,
    hours: i64,
    minutes: i64,
    /// The seconds, in microseconds.
    micros: i64,
}

impl Parts {
    fn of(months: i32, nanos: i64) -> Self {
        let months = i64::from(months);
        let time = nanos.wrapping_rem(DAY);
        Self {
            years: months.wrapping_div(12),
            months: months.wrapping_rem(12),
            days: nanos.wrapping_div(DAY),
            hours: time.wrapping_div(HOUR),
            minutes: time.wrapping_rem(HOUR).wrapping_div(MINUTE),
            micros: time.wrapping_rem(MINUTE).wrapping_div(1000),
        }
    }

    /// The parts before the time of day, and what each is called.
    const fn dated(&self) -> [(i64, &'static str); 3] {
        [
            (self.years, "year"),
            (self.months, "mon"),
            (self.days, "day"),
        ]
    }

    /// The parts of the time of day.
    const fn timed(&self) -> [i64; 3] {
        [self.hours, self.minutes, self.micros]
    }

    /// The time of day with `hours` digits of the hour at least, and without its sign.
    fn clock(&self, hours: usize) -> String {
        let seconds = seconds(self.micros);
        // Two digits are before the point.
        let filled = if self.micros.unsigned_abs() < 10_000_000 {
            "0"
        } else {
            ""
        };
        let (hour, minute) = (self.hours.unsigned_abs(), self.minutes.unsigned_abs());
        format!("{hour:0hours$}:{minute:02}:{filled}{seconds}")
    }

    /// What is more than nothing says so after what is less.
    fn in_words(&self) -> String {
        let mut parts = Vec::new();
        let mut is_after_less = false;
        for (count, unit) in self.dated() {
            if count != 0 {
                let sign = if is_after_less && count > 0 { "+" } else { "" };
                parts.push([sign, &counted(count, unit)].concat());
                is_after_less = count < 0;
            }
        }
        if parts.is_empty() || self.timed() != [0; 3] {
            let sign = sign_of(&self.timed(), if is_after_less { "+" } else { "" });
            parts.push([sign, &self.clock(2)].concat());
        }
        parts.join(" ")
    }

    /// The first part is without a sign, and the others are to it as they are to that.
    fn in_all_words(&self) -> String {
        let [years, months, days] = self.dated();
        let units = [
            years,
            months,
            days,
            (self.hours, "hour"),
            (self.minutes, "min"),
        ];
        let first = units.map(|(count, _)| count).into_iter();
        let first = first.chain([self.micros]).find(|count| *count != 0);
        let Some(first) = first.map(i64::signum) else {
            return "@ 0".to_owned();
        };
        let mut parts = vec!["@".to_owned()];
        let units = units.into_iter().filter(|(count, _)| *count != 0);
        parts.extend(units.map(|(count, unit)| counted(count.wrapping_mul(first), unit)));
        if self.micros != 0 {
            let sign = if self.micros.signum() == first {
                ""
            } else {
                "-"
            };
            let plural = if self.micros.unsigned_abs() == 1_000_000 {
                ""
            } else {
                "s"
            };
            parts.push(format!("{sign}{} sec{plural}", seconds(self.micros)));
        }
        if first < 0 {
            parts.push("ago".to_owned());
        }
        parts.join(" ")
    }

    /// A literal of the standard is of years and months or of days and a time, and of one sign.
    fn standard(&self) -> String {
        let (dated, timed) = ([self.years, self.months], self.timed());
        let of_days = [self.days, self.hours, self.minutes, self.micros];
        let all = || dated.iter().chain(&of_days);
        let is_mixed = all().any(|part| *part < 0) && all().any(|part| *part > 0);
        let (has_months, has_days) = (dated != [0; 2], of_days != [0; 4]);
        let months = format!(
            "{}-{}",
            self.years.unsigned_abs(),
            self.months.unsigned_abs()
        );
        let days = self.days.unsigned_abs();
        let time = self.clock(1);
        if is_mixed || (has_months && has_days) {
            return format!(
                "{}{months} {}{days} {}{time}",
                sign_of(&dated, "+"),
                sign_of(&[self.days], "+"),
                sign_of(&timed, "+"),
            );
        }
        let sign = if all().any(|part| *part < 0) { "-" } else { "" };
        if has_months {
            format!("{sign}{months}")
        } else if days != 0 {
            format!("{sign}{days} {time}")
        } else if has_days {
            format!("{sign}{time}")
        } else {
            "0".to_owned()
        }
    }

    fn iso_8601(&self) -> String {
        let named = |(count, unit): (i64, char)| (count != 0).then(|| format!("{count}{unit}"));
        let dated = [(self.years, 'Y'), (self.months, 'M'), (self.days, 'D')];
        let dated: String = dated.into_iter().filter_map(named).collect();
        let timed = [(self.hours, 'H'), (self.minutes, 'M')];
        let mut timed: String = timed.into_iter().filter_map(named).collect();
        if self.micros != 0 || (timed.is_empty() && dated.is_empty()) {
            let sign = sign_of(&[self.micros], "");
            timed.extend([sign, &seconds(self.micros), "S"]);
        }
        let between = if timed.is_empty() { "" } else { "T" };
        format!("P{dated}{between}{timed}")
    }
}

/// `-` if one of `parts` is less than nothing, and else `other`.
fn sign_of<'a>(parts: &[i64], other: &'a str) -> &'a str {
    if parts.iter().any(|part| *part < 0) {
        "-"
    } else {
        other
    }
}

/// `count` of `unit`.
fn counted(count: i64, unit: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {unit}{plural}")
}

/// The seconds that `micros` are, without their sign.
fn seconds(micros: i64) -> String {
    let micros = micros.unsigned_abs();
    let (whole, micros) = (micros.div_euclid(1_000_000), micros.rem_euclid(1_000_000));
    if micros == 0 {
        whole.to_string()
    } else {
        let fraction = format!("{whole}.{micros:06}");
        fraction.trim_end_matches('0').to_owned()
    }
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
    use super::{DAY, HOUR, IntervalStyle, MINUTE, SECOND, read};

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
            ("-1 mons +1 day 02:00:00", -1, DAY + 2 * HOUR),
            ("-1 years +02:00:00", -12, 2 * HOUR),
            ("1 mon -1 days", 1, -DAY),
            ("-2 days -03:00:00", 0, -2 * DAY - 3 * HOUR),
            ("00:00:00.000001", 0, 1000),
        ] {
            assert_eq!(IntervalStyle::Postgres.write(months, nanos), spelt);
            assert_eq!(read(spelt), Some((months, nanos)), "{spelt}");
        }
    }

    #[test]
    fn a_style_is_called_as_in_postgresql() {
        for (name, style) in IntervalStyle::NAMED {
            assert_eq!(IntervalStyle::named(&name.to_uppercase()), Some(style));
            assert_eq!(style.name(), name);
        }
        assert_eq!(IntervalStyle::named("iso"), None);
        assert_eq!(IntervalStyle::default(), IntervalStyle::Postgres);
    }

    /// The answers are those of PostgreSQL 18.
    #[test]
    fn a_span_is_written_in_each_style() {
        let half = SECOND / 2;
        for (months, nanos, iso_8601, verbose, standard) in [
            (0, 0, "PT0S", "@ 0", "0"),
            (
                14,
                3 * DAY + 4 * HOUR + 5 * MINUTE + 6 * SECOND + half,
                "P1Y2M3DT4H5M6.5S",
                "@ 1 year 2 mons 3 days 4 hours 5 mins 6.5 secs",
                "+1-2 +3 +4:05:06.5",
            ),
            (
                0,
                -(4 * HOUR + 5 * MINUTE + 6 * SECOND + 123_456_000),
                "PT-4H-5M-6.123456S",
                "@ 4 hours 5 mins 6.123456 secs ago",
                "-4:05:06.123456",
            ),
            (
                -14,
                -3 * DAY - SECOND,
                "P-1Y-2M-3DT-1S",
                "@ 1 year 2 mons 3 days 1 sec ago",
                "-1-2 -3 -0:00:01",
            ),
            (1, -DAY, "P1M-1D", "@ 1 mon -1 days", "+0-1 -1 +0:00:00"),
            (
                -1,
                DAY + HOUR + MINUTE + 12 * SECOND,
                "P-1M1DT1H1M12S",
                "@ 1 mon -1 days -1 hours -1 mins -12 secs ago",
                "-0-1 +1 +1:01:12",
            ),
            (12, 0, "P1Y", "@ 1 year", "1-0"),
            (-1, 0, "P-1M", "@ 1 mon ago", "-0-1"),
            (0, DAY, "P1D", "@ 1 day", "1 0:00:00"),
            (
                0,
                -2 * DAY - HOUR,
                "P-2DT-1H",
                "@ 2 days 1 hour ago",
                "-2 1:00:00",
            ),
            (0, MINUTE, "PT1M", "@ 1 min", "0:01:00"),
            (0, -half, "PT-0.5S", "@ 0.5 secs ago", "-0:00:00.5"),
            (
                0,
                11 * HOUR + 10 * SECOND,
                "PT11H10S",
                "@ 11 hours 10 secs",
                "11:00:10",
            ),
            (12, SECOND, "P1YT1S", "@ 1 year 1 sec", "+1-0 +0 +0:00:01"),
        ] {
            let written = |style: IntervalStyle| style.write(months, nanos);
            assert_eq!(written(IntervalStyle::Iso8601), iso_8601);
            assert_eq!(written(IntervalStyle::Verbose), verbose);
            assert_eq!(written(IntervalStyle::Standard), standard);
        }
    }

    #[test]
    fn a_sign_before_all_is_of_all_in_the_standard() {
        for (spelt, standard) in [
            ("-1 2:00", "-1 -2:00"),
            (" -1 day 2 hours", "-1 day -2 hours"),
            ("-1-2 3 4:05", "-1-2 -3 -4:05"),
            ("-1 +2:00", "-1 +2:00"),
            ("-1 -2:00", "-1 -2:00"),
            ("1 2:00", "1 2:00"),
            ("1 day", "1 day"),
            ("", ""),
        ] {
            assert_eq!(IntervalStyle::Standard.signed(spelt), standard, "{spelt}");
            assert_eq!(IntervalStyle::Postgres.signed(spelt), spelt);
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
