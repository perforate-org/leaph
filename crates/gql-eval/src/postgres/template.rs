//! Dates and times as a template has them, `YYYY-MM-DD HH24:MI`, in a text or read from one.
//!
//! A template is made of patterns, and of letters that stand for themselves. A pattern may follow
//! `FM`, which leaves out what fills it to its width, and be followed by `TH`, the ending of its
//! number. What has a zone is told by a clock of UTC.

mod figures;
pub(super) mod number;
mod read;

pub(super) use read::read;

use std::borrow::Cow;

use leaph_gql::value::temporal::{days_to_ymd, ymd_to_days};
use leaph_gql::{Value, spelling};

use super::INVALID;
use super::when::iso_day_of_week;
use super::zone::Zone;
use crate::scalar::ExprEvaluationError;
use crate::temporal::Moment;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// From a Monday, which is 1.
const DAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

const ROMAN: [&str; 12] = [
    "I", "II", "III", "IV", "V", "VI", "VII", "VIII", "IX", "X", "XI", "XII",
];

/// The day before the first of 1970 as the Julian calendar counts days.
const JULIAN: i64 = 2_440_588;

/// What a pattern stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pattern {
    /// The last digits of the year, as many as are said.
    Year(usize),
    /// The year with a comma.
    YearApart,
    /// The same of the year that the week is of.
    IsoYear(usize),
    Century,
    Quarter,
    Month,
    MonthName,
    MonthShort,
    MonthRoman,
    WeekOfYear,
    WeekOfMonth,
    IsoWeek,
    DayOfYear,
    IsoDayOfYear,
    Day,
    DayOfWeek,
    IsoDayOfWeek,
    DayName,
    DayShort,
    Julian,
    Hour,
    HourOfHalf,
    Minute,
    Second,
    /// So many digits of the fraction of a second.
    Fraction(usize),
    SecondOfDay,
    /// `AM` or `PM`.
    Half,
    /// `A.M.` or `P.M.`
    HalfDotted,
    /// `BC` or `AD`.
    Era,
    /// `B.C.` or `A.D.`
    EraDotted,
    Zone,
    ZoneHour,
    ZoneMinute,
    ZoneOffset,
}

/// Each pattern as it is written, the longer before those that they begin with.
const PATTERNS: &[(&str, Pattern)] = &[
    ("A.D.", Pattern::EraDotted),
    ("A.M.", Pattern::HalfDotted),
    ("AD", Pattern::Era),
    ("AM", Pattern::Half),
    ("B.C.", Pattern::EraDotted),
    ("BC", Pattern::Era),
    ("CC", Pattern::Century),
    ("DAY", Pattern::DayName),
    ("DDD", Pattern::DayOfYear),
    ("DD", Pattern::Day),
    ("DY", Pattern::DayShort),
    ("D", Pattern::DayOfWeek),
    ("FF1", Pattern::Fraction(1)),
    ("FF2", Pattern::Fraction(2)),
    ("FF3", Pattern::Fraction(3)),
    ("FF4", Pattern::Fraction(4)),
    ("FF5", Pattern::Fraction(5)),
    ("FF6", Pattern::Fraction(6)),
    ("HH24", Pattern::Hour),
    ("HH12", Pattern::HourOfHalf),
    ("HH", Pattern::HourOfHalf),
    ("IDDD", Pattern::IsoDayOfYear),
    ("ID", Pattern::IsoDayOfWeek),
    ("IW", Pattern::IsoWeek),
    ("IYYY", Pattern::IsoYear(4)),
    ("IYY", Pattern::IsoYear(3)),
    ("IY", Pattern::IsoYear(2)),
    ("I", Pattern::IsoYear(1)),
    ("J", Pattern::Julian),
    ("MI", Pattern::Minute),
    ("MM", Pattern::Month),
    ("MONTH", Pattern::MonthName),
    ("MON", Pattern::MonthShort),
    ("MS", Pattern::Fraction(3)),
    ("OF", Pattern::ZoneOffset),
    ("P.M.", Pattern::HalfDotted),
    ("PM", Pattern::Half),
    ("Q", Pattern::Quarter),
    ("RM", Pattern::MonthRoman),
    ("SSSSS", Pattern::SecondOfDay),
    ("SSSS", Pattern::SecondOfDay),
    ("SS", Pattern::Second),
    ("TZH", Pattern::ZoneHour),
    ("TZM", Pattern::ZoneMinute),
    ("TZ", Pattern::Zone),
    ("US", Pattern::Fraction(6)),
    ("WW", Pattern::WeekOfYear),
    ("W", Pattern::WeekOfMonth),
    ("Y,YYY", Pattern::YearApart),
    ("YYYY", Pattern::Year(4)),
    ("YYY", Pattern::Year(3)),
    ("YY", Pattern::Year(2)),
    ("Y", Pattern::Year(1)),
];

/// Whether what a pattern stands for is as wide as the pattern says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Width {
    Filled,
    Bare,
}

/// The letters of a word, as those of its pattern are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Letters {
    Upper,
    Capital,
    Lower,
}

/// The ending of a number, `st`, if it has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    None,
    Upper,
    Lower,
}

/// A part of a template.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Piece {
    /// A letter that stands for itself.
    Letter(char),
    /// The same between quotes.
    Quoted(char),
    /// A pattern.
    Of {
        pattern: Pattern,
        width: Width,
        letters: Letters,
        ending: Ending,
    },
}

/// What follows `prefix` in `text`, in letters of either case.
fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let (start, rest) = text.split_at_checked(prefix.len())?;
    start.eq_ignore_ascii_case(prefix).then_some(rest)
}

/// What follows `pattern` in a template, with how its letters are. They are all of one case, but
/// that a name may have the first of its letters large.
fn matched<'a>(text: &'a str, spelt: &str, pattern: Pattern) -> Option<(Letters, &'a str)> {
    let rest = after(text, spelt)?;
    let mut letters = text
        .get(..spelt.len())?
        .chars()
        .filter(char::is_ascii_alphabetic);
    let is_large = letters.next()?.is_ascii_uppercase();
    let (large, small): (Vec<_>, Vec<_>) = letters.partition(char::is_ascii_uppercase);
    let is_name = matches!(
        pattern,
        Pattern::MonthName | Pattern::MonthShort | Pattern::DayName | Pattern::DayShort
    );
    let letters = match (is_large, large.is_empty(), small.is_empty()) {
        (true, _, true) => Letters::Upper,
        (false, true, _) => Letters::Lower,
        (true, true, _) if is_name => Letters::Capital,
        _ => return None,
    };
    Some((letters, rest))
}

/// The parts of `template`.
fn pieces(template: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut rest = template;
    let mut width = Width::Filled;
    'parts: while let Some(letter) = rest.chars().next() {
        if let Some(more) = rest.strip_prefix("FM").or_else(|| rest.strip_prefix("fm")) {
            (rest, width) = (more, Width::Bare);
            continue;
        }
        for (spelt, pattern) in PATTERNS {
            let Some((letters, more)) = matched(rest, spelt, *pattern) else {
                continue;
            };
            let (ending, more) = match (more.strip_prefix("TH"), more.strip_prefix("th")) {
                (Some(more), _) => (Ending::Upper, more),
                (_, Some(more)) => (Ending::Lower, more),
                _ => (Ending::None, more),
            };
            pieces.push(Piece::Of {
                pattern: *pattern,
                width,
                letters,
                ending,
            });
            (rest, width) = (more, Width::Filled);
            continue 'parts;
        }
        rest = rest.get(letter.len_utf8()..).unwrap_or_default();
        if letter != '"' {
            pieces.push(Piece::Letter(letter));
            continue;
        }
        let mut quoted = rest.char_indices();
        let mut end = rest.len();
        while let Some((place, letter)) = quoted.next() {
            match letter {
                '"' => {
                    end = place + 1;
                    break;
                }
                '\\' => pieces.extend(quoted.next().map(|(_, letter)| Piece::Quoted(letter))),
                letter => pieces.push(Piece::Quoted(letter)),
            }
        }
        rest = rest.get(end..).unwrap_or_default();
    }
    pieces
}

/// A date and a time, or an interval, by its parts.
struct Parts {
    year: i64,
    month: i64,
    day: i64,
    /// The nanoseconds of the day, below zero in an interval back.
    nanos: i64,
    /// The days since 1970 of a date.
    days: Option<i32>,
    zone: Option<Placed>,
}

/// The zone of a moment.
#[derive(Clone, Debug)]
struct Placed {
    /// The seconds that its clocks are ahead of UTC then.
    ahead: i32,
    /// What it is called then.
    name: String,
}

const SECOND: i64 = 1_000_000_000;
const HOUR: i64 = 3_600 * SECOND;
const DAY: i64 = 24 * HOUR;

impl Parts {
    fn of(value: &Value) -> Result<Self, ExprEvaluationError> {
        if let Value::Duration(months, nanos) = value {
            return Ok(Self {
                year: i64::from(months / 12),
                month: i64::from(months % 12),
                day: nanos / DAY,
                nanos: nanos % DAY,
                days: None,
                zone: None,
            });
        }
        let overflow = || ExprEvaluationError::NumericOverflow;
        if let Value::Time(nanos) | Value::LocalTime(nanos) = value {
            let nanos = i64::try_from(*nanos).map_err(|_| overflow())?;
            return Self::of(&Value::Duration(0, nanos));
        }
        let moment = Moment::of(value).ok_or(INVALID)?;
        let (days, nanos) = moment.civil().ok_or_else(overflow)?;
        let (year, month, day) = days_to_ymd(days);
        let has_zone = !matches!(value, Value::LocalDateTime(..));
        let zone = has_zone.then(|| Placed {
            ahead: 0,
            name: "UTC".to_owned(),
        });
        Ok(Self {
            year: i64::from(year),
            month: i64::from(month),
            day: i64::from(day),
            nanos: i64::try_from(nanos).map_err(|_| overflow())?,
            days: Some(days),
            zone,
        })
    }

    /// The day of a date. An interval is of none.
    fn date(&self) -> Result<i32, ExprEvaluationError> {
        self.days.ok_or(INVALID)
    }

    /// The day of the year, from 1.
    fn day_of_year(&self) -> Result<i64, ExprEvaluationError> {
        let days = self.date()?;
        let year = i32::try_from(self.year).ok();
        let first = year.and_then(|year| ymd_to_days(year, 1, 1));
        let first = first.ok_or(ExprEvaluationError::NumericOverflow)?;
        Ok(i64::from(days) - i64::from(first) + 1)
    }

    /// The year that the week of the day is of, and the day of that year from 1.
    fn iso(&self) -> Result<(i64, i64), ExprEvaluationError> {
        let days = self.date()?;
        let of_week = i64::from(iso_day_of_week(days));
        let thursday = i32::try_from(i64::from(days) + 4 - of_week);
        let thursday = thursday.map_err(|_| ExprEvaluationError::NumericOverflow)?;
        let (year, _, _) = days_to_ymd(thursday);
        let first = ymd_to_days(year, 1, 1).ok_or(ExprEvaluationError::NumericOverflow)?;
        let week = (i64::from(thursday) - i64::from(first)) / 7;
        Ok((i64::from(year), week * 7 + of_week))
    }

    /// `year` as its era counts it, which has no year 0. That of an interval is as it is.
    const fn of_era(&self, year: i64) -> i64 {
        if self.days.is_some() && year <= 0 {
            1 - year
        } else {
            year
        }
    }

    /// The number that `pattern` stands for, and to how many digits it is filled.
    fn number(&self, pattern: Pattern) -> Result<(i64, usize), ExprEvaluationError> {
        let hour = self.nanos / HOUR;
        let last = |year: i64, digits: usize| {
            let year = self.of_era(year);
            let bound = u32::try_from(digits).ok().filter(|digits| *digits < 4);
            let bound = bound.and_then(|digits| 10_i64.checked_pow(digits));
            (bound.map_or(year, |bound| year % bound), digits)
        };
        Ok(match pattern {
            Pattern::Year(digits) => last(self.year, digits),
            Pattern::IsoYear(digits) => last(self.iso()?.0, digits),
            Pattern::Century => {
                let of_date = |year: i64| (year - 1).div_euclid(100) + 1;
                let century = match self.days {
                    Some(_) => of_date(self.year),
                    None => self.year / 100,
                };
                (
                    if self.days.is_some() && century <= 0 {
                        century - 1
                    } else {
                        century
                    },
                    2,
                )
            }
            Pattern::Quarter if self.month == 0 => return Err(INVALID),
            Pattern::Quarter => ((self.month - 1) / 3 + 1, 1),
            Pattern::Month => (self.month, 2),
            Pattern::Day => (self.day, 2),
            Pattern::WeekOfYear => ((self.day_of_year()? - 1) / 7 + 1, 2),
            Pattern::WeekOfMonth => ((self.day - 1) / 7 + 1, 1),
            Pattern::IsoWeek => ((self.iso()?.1 - 1) / 7 + 1, 2),
            Pattern::DayOfYear => (self.day_of_year()?, 3),
            Pattern::IsoDayOfYear => (self.iso()?.1, 3),
            Pattern::DayOfWeek => (i64::from(iso_day_of_week(self.date()?) % 7) + 1, 1),
            Pattern::IsoDayOfWeek => (i64::from(iso_day_of_week(self.date()?)), 1),
            Pattern::Julian => (i64::from(self.date()?) + JULIAN, 1),
            Pattern::Hour => (hour, 2),
            Pattern::HourOfHalf => (if hour % 12 == 0 { 12 } else { hour % 12 }, 2),
            Pattern::Minute => (self.nanos / (60 * SECOND) % 60, 2),
            Pattern::Second => (self.nanos / SECOND % 60, 2),
            Pattern::SecondOfDay => (self.nanos / SECOND, 1),
            Pattern::Fraction(digits) => {
                let left = u32::try_from(9_usize.saturating_sub(digits)).unwrap_or(0);
                (self.nanos % SECOND / 10_i64.pow(left), digits)
            }
            _ => return Err(INVALID),
        })
    }

    /// The word that `pattern` stands for, in the letters that it has in a sentence, and how wide
    /// it may be. `None` of a pattern that is no word.
    fn word(
        &self,
        pattern: Pattern,
    ) -> Result<Option<(Cow<'static, str>, usize)>, ExprEvaluationError> {
        if let Some(word) = self.zone_word(pattern) {
            return Ok(Some(word));
        }
        let named = |names: &[&'static str], place: i64| {
            let place = usize::try_from(place - 1).ok();
            place
                .and_then(|place| names.get(place).copied())
                .ok_or(INVALID)
        };
        let is_late = self.nanos / HOUR % 24 >= 12;
        let is_before = self.year <= 0;
        let short = |name: &'static str| (name.get(..3).unwrap_or(name), 3);
        let (word, width) = match pattern {
            Pattern::MonthName | Pattern::MonthShort if self.days.is_none() => {
                return Err(INVALID);
            }
            Pattern::MonthName => (named(&MONTHS, self.month)?, 9),
            Pattern::MonthShort => short(named(&MONTHS, self.month)?),
            Pattern::MonthRoman => (named(&ROMAN, self.month)?, 4),
            Pattern::DayName => (named(&DAYS, i64::from(iso_day_of_week(self.date()?)))?, 9),
            Pattern::DayShort => short(named(&DAYS, i64::from(iso_day_of_week(self.date()?)))?),
            Pattern::Half => (if is_late { "PM" } else { "AM" }, 2),
            Pattern::HalfDotted => (if is_late { "P.M." } else { "A.M." }, 4),
            Pattern::Era => (if is_before { "BC" } else { "AD" }, 2),
            Pattern::EraDotted => (if is_before { "B.C." } else { "A.D." }, 4),
            _ => return Ok(None),
        };
        Ok(Some((Cow::Borrowed(word), width)))
    }

    /// The same of a `pattern` that is about the zone. What has none is as in UTC, but for a name.
    fn zone_word(&self, pattern: Pattern) -> Option<(Cow<'static, str>, usize)> {
        let ahead = self.zone.as_ref().map_or(0, |zone| zone.ahead);
        let name = || self.zone.as_ref().map(|zone| zone.name.clone());
        let word = match pattern {
            Pattern::Zone => name().unwrap_or_default(),
            Pattern::ZoneOffset => spelling::write_offset(ahead),
            Pattern::ZoneHour => spelling::write_offset(ahead).chars().take(3).collect(),
            Pattern::ZoneMinute => format!("{:02}", ahead.unsigned_abs() / 60 % 60),
            _ => return None,
        };
        let width = word.chars().count();
        Some((Cow::Owned(word), width))
    }
}

/// `value`, a date and time or an interval, as `template` has it.
pub(super) fn written(value: &Value, template: &str) -> Result<String, ExprEvaluationError> {
    laid_out(&Parts::of(value)?, template)
}

/// The moment `value` as `template` has it, by the clocks of `zone`.
pub(super) fn written_in(
    zone: &Zone,
    value: &Value,
    template: &str,
) -> Result<String, ExprEvaluationError> {
    let overflow = || ExprEvaluationError::NumericOverflow;
    let utc = Moment::of(value).and_then(Moment::utc).ok_or(INVALID)?;
    let ahead = zone.at(utc).and_then(|ahead| i32::try_from(ahead).ok());
    let placed = Placed {
        ahead: ahead.ok_or_else(overflow)?,
        name: zone.abbreviation(value).ok_or_else(overflow)?,
    };
    let parts = Parts {
        zone: Some(placed),
        ..Parts::of(&zone.converted(value)?)?
    };
    laid_out(&parts, template)
}

/// Whether what is read by `template` says what zone it is of.
pub(super) fn says_zone(template: &str) -> bool {
    let is_zone = |piece| {
        matches!(
            piece,
            Piece::Of {
                pattern: Pattern::ZoneHour,
                ..
            }
        )
    };
    pieces(template).into_iter().any(is_zone)
}

fn laid_out(parts: &Parts, template: &str) -> Result<String, ExprEvaluationError> {
    let mut text = String::with_capacity(template.len());
    for piece in pieces(template) {
        let (pattern, width, letters, ending) = match piece {
            Piece::Letter(letter) | Piece::Quoted(letter) => {
                text.push(letter);
                continue;
            }
            Piece::Of {
                pattern,
                width,
                letters,
                ending,
            } => (pattern, width, letters, ending),
        };
        if let Some((word, filled)) = parts.word(pattern)? {
            let filled = if width == Width::Filled { filled } else { 0 };
            let word = match letters {
                Letters::Upper => word.to_uppercase(),
                Letters::Lower => word.to_lowercase(),
                Letters::Capital => word.into_owned(),
            };
            text.push_str(&word);
            let blanks = filled.saturating_sub(word.chars().count());
            text.extend(std::iter::repeat_n(' ', blanks));
            continue;
        }
        let number = if pattern == Pattern::YearApart {
            let year = parts.of_era(parts.year);
            format!("{},{:03}", year / 1_000, (year % 1_000).abs())
        } else {
            let (number, digits) = parts.number(pattern)?;
            // The sign of an interval back is beside its digits, but those of the days.
            let is_apart = number < 0 && pattern != Pattern::Day;
            let digits = digits + usize::from(is_apart);
            let is_fraction = matches!(pattern, Pattern::Fraction(_));
            if width == Width::Filled || is_fraction {
                format!("{number:0digits$}")
            } else {
                number.to_string()
            }
        };
        text.push_str(&number);
        text.push_str(&ended(&number, ending));
    }
    Ok(text)
}

/// The `ending` of `number`: `st`, `nd`, `rd` or `th`.
fn ended(number: &str, ending: Ending) -> String {
    let mut digits = number.bytes().rev();
    let last = digits.next();
    let ends = match (digits.next(), last) {
        (Some(b'1'), _) => "th",
        (_, Some(b'1')) => "st",
        (_, Some(b'2')) => "nd",
        (_, Some(b'3')) => "rd",
        _ => "th",
    };
    match ending {
        Ending::None => String::new(),
        Ending::Upper => ends.to_uppercase(),
        Ending::Lower => ends.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    //! The answers are those of PostgreSQL 16.

    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;
    use leaph_gql::value::temporal::{parse_date, parse_local_datetime};

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    const SECOND: i64 = 1_000_000_000;
    const HOUR: i64 = 3_600 * SECOND;
    const DAY: i64 = 24 * HOUR;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn moment(spelt: &str) -> Value {
        let (seconds, nanos) = parse_local_datetime(spelt).expect("a date and a time");
        Value::LocalDateTime(seconds, nanos)
    }

    fn shaped(value: Value, template: &str) -> Result<Value, ExprEvaluationError> {
        eval_postgres_function(F::Shaped, &[value, text(template)])
    }

    /// A moment, a template and what the one is by the other.
    const MOMENTS: &[(&str, &str, &str)] = &[
        (
            "2023-11-27 17:06:23.000000",
            "FMIYYY-FMHH-SSSS DDTH I/",
            "2023-5-61583 27TH 3/",
        ),
        (
            "2000-09-28 05:06:37.000000",
            "FMFF3TH:J.Day:",
            "000TH:2451816.Thursday :",
        ),
        (
            "2021-02-17 15:56:21.123456",
            "Y,YYY\"T\"FMW\"of \"MSth.",
            "2,021T3of 123rd.",
        ),
        (
            "2025-06-15 11:10:39.000000",
            "FMA.M.:DYth\"T\"IxD\"T\"",
            "A.M.:SUNT5x1T",
        ),
        ("0900-03-08 00:31:53.000000", "CC.WWxSSSSS ", "09.10x1913 "),
        ("2025-09-13 12:06:30.123456", "FMMon-", "Sep-"),
        (
            "2021-09-17 11:09:44.000000",
            "SSSSS, Q:A.M.:p.m.:ad:",
            "40184, 3:A.M.:a.m.:ad:",
        ),
        (
            "2022-12-01 08:30:16.000000",
            "DAY.DDDTH:W SSSSS-IY:",
            "THURSDAY .335TH:1 30616-22:",
        ),
        (
            "1999-05-25 18:20:16.123456",
            "FMAM\"of \"ad\"T\"",
            "PMof adT",
        ),
        ("0900-09-28 14:49:11.000000", "FMday-WWx", "tuesday-39x"),
        (
            "0044-09-07 08:02:49.000000",
            "YYY-SSxFMmonthxDyxMonth:",
            "044-49xseptemberxWedxSeptember:",
        ),
        (
            "2020-01-15 14:45:01.123456",
            "RM-FMp.m.-FMmonthTH, ",
            "I   -p.m.-january, ",
        ),
        (
            "2000-10-17 22:15:07.000000",
            "FMMON, Monxmonth ",
            "OCT, Octxoctober   ",
        ),
        (
            "2023-09-07 07:21:12.000000",
            "Y FMAM\"T\"FMIYYY\"T\"MS:",
            "3 AMT2023T000:",
        ),
        ("0900-03-01 08:23:21.250000", "FMrm/FMIDDDthx", "iii/57thx"),
        (
            "0001-02-03 04:25:37.000000",
            "FMrm-dy/FF3\"T\"FF6/",
            "ii-sat/000T000000/",
        ),
        (
            "2025-03-27 22:57:32.123456",
            "FMdy HH24:FMYY.IDDDxFMYYY:",
            "thu 22:25.088x25:",
        ),
        (
            "2024-02-28 16:57:34.000000",
            "FMAM-MONTH:FMSSSSS\"of \"Y,YYY, SS:",
            "PM-FEBRUARY :61054of 2,024, 34:",
        ),
        (
            "2025-03-14 10:18:19.250000",
            "MONTHxIY/FMDy\"of \"",
            "MARCH    x25/Friof ",
        ),
        (
            "2020-12-22 12:12:00.250000",
            "FMDY, MON:RM\"of \"mon CC ",
            "TUE, DEC:XII of dec 21 ",
        ),
        (
            "0044-01-03 11:26:56.000000",
            "Mon, IDth:DAY.dayth:A.M.\"T\"",
            "Jan, 7th:SUNDAY   .sunday   :A.M.T",
        ),
        (
            "2021-05-17 01:40:54.250000",
            "HH24-J\"T\"DDD.DDD-",
            "01-2459352T137.137-",
        ),
        (
            "2025-10-21 20:26:52.000000",
            "rm\"of \"YYYY\"T\"Dayth/FMIYY FMAM, ",
            "x   of 2025TTuesday  /25 PM, ",
        ),
        (
            "2023-12-28 06:43:11.123456",
            "IY.Month\"T\"FMY,YYY\"T\"US, FMrmx",
            "23.December T2,023T123456, xiix",
        ),
        (
            "2021-10-28 02:50:02.123456",
            "J\"T\"YYYYth J/FF1-FMMS/",
            "2459516T2021st 2459516/1-123/",
        ),
        (
            "2020-01-21 21:52:39.000000",
            "FF6\"of \"WW\"of \"Q-SSSSS\"T\"",
            "000000of 03of 1-78759T",
        ),
        (
            "2024-11-28 15:22:34.000000",
            "BC:Y\"of \"Month DayxA.M.thx",
            "AD:4of November  Thursday xP.M.x",
        ),
        ("2024-06-19 06:12:13.000000", "FMFF1.", "0."),
        (
            "2021-04-16 11:55:06.250000",
            "CC dy-FMHH12:A.M.-",
            "21 fri-11:A.M.-",
        ),
        (
            "2020-10-04 22:05:16.250000",
            "FMIYYYxDAY.FF6 IWTH Dy\"of \"",
            "2020xSUNDAY   .250000 40TH Sunof ",
        ),
        (
            "2025-03-03 02:56:38.123456",
            "FMI:MONth IW\"of \"",
            "5:MAR 10of ",
        ),
        (
            "2023-12-27 00:40:24.123456",
            "dyTH.MONTH\"T\"HH12.a.d..US:",
            "wed.DECEMBER T12.a.d..123456:",
        ),
        (
            "2020-06-06 02:20:27.000000",
            "mon\"T\"Day FMSSSSS, BC-dyTH ",
            "junTSaturday  8427, AD-sat ",
        ),
        (
            "2026-07-12 05:55:15.250000",
            "month:A.M.TH.Y\"of \"pm:US/",
            "july     :A.M..6of am:250000/",
        ),
        ("2020-05-17 17:38:24.250000", "a.d.\"T\"", "a.d.T"),
        (
            "2024-11-23 08:38:57.123456",
            "JxFMpmxFMa.d.\"T\"FMFF3, FMFF3TH:",
            "2460638xamxa.d.T123, 123RD:",
        ),
        ("2023-06-19 14:25:16.000000", "FMMON-FMB.C.-", "JUN-A.D.-"),
        (
            "2022-12-18 14:14:34.000000",
            "HH12th-IxB.C.-FF6\"of \"DD:",
            "02nd-2xA.D.-000000of 18:",
        ),
        (
            "2026-06-19 10:33:41.000000",
            "MONTH, DDDTH-DD\"T\"FMHH24 HH, ",
            "JUNE     , 170TH-19T10 10, ",
        ),
        (
            "1999-03-28 13:09:45.250000",
            "FMIDDD FMYTH/FMrm.YYY:DDth.",
            "84 9TH/iii.999:28th.",
        ),
        ("2026-01-02 03:04:05", "Hh24 Yyyy Mi mi", "Hh24 6026 M6 04"),
        ("2026-01-02 03:04:05", "\"a \\\" b\" DD", "a \" b 02"),
        ("2026-01-02 03:04:05", "TZ|TZH|TZM", "|+00|00"),
    ];

    #[test]
    fn a_moment_is_as_its_template_has_it() {
        for (when, template, made) in MOMENTS {
            let found = shaped(moment(when), template);
            assert_eq!(found, Ok(text(made)), "{when} as {template}");
        }
    }

    #[test]
    fn a_date_and_a_moment_with_a_zone_are_too() {
        let day = |spelt: &str| Value::Date(parse_date(spelt).expect("a date"));
        for (value, template, made) in [
            (day("-0043-03-15"), "YYYY-MM-DD BC CC", "0044-03-15 BC -01"),
            (
                day("2026-01-02"),
                "D FMDay, FMDDth FMMonth \"Year\": YYYY Y,YYY",
                "6 Friday, 2nd January Year: 2026 2,026",
            ),
            (Value::DateTime(0, 0), "HH24 TZ OF", "00 UTC +00"),
            (
                Value::ZonedDateTime(3_600, 0, 7_200),
                "HH24:MI TZH",
                "01:00 +00",
            ),
        ] {
            assert_eq!(shaped(value, template), Ok(text(made)), "{template}");
        }
    }

    #[test]
    fn an_interval_or_a_time_is_too() {
        let ago = -(3 * DAY + 4 * HOUR + 306 * SECOND + 789_000_000);
        let all = "YYYY|YYY|MM|DD|HH24|HH12|MI|SS|MS|SSSS|Q";
        for (value, template, made) in [
            (
                Value::Duration(-14, ago),
                all,
                "-0001|-001|-02|-3|-04|-04|-05|-06|-789|-14706|0",
            ),
            (Value::Duration(15, 0), "YYYY MM Q", "0001 03 1"),
            (Value::LocalTime(36_672 * 1_000_000_000), "HH24:MI", "10:11"),
            (Value::Time(0), "HH12", "12"),
        ] {
            assert_eq!(shaped(value, template), Ok(text(made)), "{template}");
        }
        for template in ["Month", "Day", "DDD", "J", "IYYY"] {
            let refused = shaped(Value::Duration(1, 0), template);
            assert_eq!(
                refused,
                Err(ExprEvaluationError::InvalidValue),
                "{template}"
            );
        }
    }

    /// A text, a template and the moment that the one says by the other.
    const TEXTS: &[(&str, &str, &str)] = &[
        (
            "2024-05-09 12:58:54",
            "YYYY-MM-DD HH24:MI:SS",
            "2024-05-09 12:58:54.000000 AD",
        ),
        (
            "14th November  2025",
            "DDth Month YYYY",
            "2025-11-14 00:00:00.000000 AD",
        ),
        ("1220", "HH24MI", "0001-01-01 12:20:00.000000 BC"),
        (
            "2024-02-28 17:48:15.000",
            "YYYY-MM-DD HH24:MI:SS.MS",
            "2024-02-28 17:48:15.000000 AD",
        ),
        ("22/09/28", "YY/MM/DD", "2022-09-28 00:00:00.000000 AD"),
        ("2,021-11", "Y,YYY-MM", "2021-11-01 00:00:00.000000 AD"),
        (
            "07.01.2000 13:03",
            "DD.MM.YYYY HH24:MI",
            "2000-01-07 13:03:00.000000 AD",
        ),
        ("21", "CC", "2001-01-01 00:00:00.000000 AD"),
        (
            "August 11, 2022 10:22:28 AM",
            "FMMonth FMDD, YYYY HH12:MI:SS AM",
            "2022-08-11 10:22:28.000000 AD",
        ),
        (
            "21.04.2021 13:55",
            "SSSS YYYY",
            "0004-01-01 00:00:21.000000 AD",
        ),
        ("20240728", "YYYYMMDD", "2024-07-28 00:00:00.000000 AD"),
        ("024 06", "YYY MM", "2024-06-01 00:00:00.000000 AD"),
        ("0 10", "Y MM", "2000-10-01 00:00:00.000000 AD"),
        ("XI   2025", "RM YYYY", "2025-11-01 00:00:00.000000 AD"),
        ("0900-05-01", "YYYY-MM-DD", "0900-05-01 00:00:00.000000 AD"),
        ("2023 3", "YYYY Q", "2023-01-01 00:00:00.000000 AD"),
        (
            "09000628135820",
            "YYYYMMDDHH24MISS",
            "0900-06-28 13:58:20.000000 AD",
        ),
        (
            "2025-10-03T16:28:36.000000",
            "YYYY-MM-DD\"T\"HH24:MI:SS.US",
            "2025-10-03 16:28:36.000000 AD",
        ),
        (
            "Wed, 03 Jan 2024",
            "Dy, DD Mon YYYY",
            "2024-01-03 00:00:00.000000 AD",
        ),
        ("05/20/0044", "YYYY-DDD", "0005-01-20 00:00:00.000000 AD"),
        ("2459109", "J", "2020-09-16 00:00:00.000000 AD"),
        ("07/15/2025", "MM/DD/YYYY", "2025-07-15 00:00:00.000000 AD"),
        (
            "28 Sep 2023",
            "DD Mon YYYY",
            "2023-09-28 00:00:00.000000 AD",
        ),
        ("26-1-2", "YY-MM-DD", "2026-01-02 00:00:00.000000 AD"),
        ("75-1-2", "YY-MM-DD", "1975-01-02 00:00:00.000000 AD"),
        ("520", "YYY", "1520-01-01 00:00:00.000000 AD"),
        ("0026", "YYY", "0026-01-01 00:00:00.000000 AD"),
        ("44 BC", "YYYY BC", "0044-01-01 00:00:00.000000 BC"),
        (
            "2026-W05-3",
            "IYYY-\"W\"IW-ID",
            "2026-01-28 00:00:00.000000 AD",
        ),
        ("2026-00-00", "YYYY-MM-DD", "2026-01-01 00:00:00.000000 AD"),
        (
            "2nd Jan 2026",
            "DDTH Mon YYYY",
            "2026-01-02 00:00:00.000000 AD",
        ),
        (
            "02 Jan 2026 rest",
            "DD Mon YYYY",
            "2026-01-02 00:00:00.000000 AD",
        ),
        ("", "YYYY", "0001-01-01 00:00:00.000000 BC"),
        ("12:04 am", "HH12:MI AM", "0001-01-01 00:04:00.000000 BC"),
        ("12:04 PM", "HH12:MI AM", "0001-01-01 12:04:00.000000 BC"),
        (
            "2026-01-02 23:04:05+05",
            "YYYY-MM-DD HH24:MI:SSTZH",
            "2026-01-02 18:04:05.000000 AD",
        ),
        (
            "2026-01-02 23:04:05 -05:30",
            "YYYY-MM-DD HH24:MI:SS TZH:TZM",
            "2026-01-03 04:34:05.000000 AD",
        ),
    ];

    #[test]
    fn a_text_is_read_by_its_template() {
        let shown = "YYYY-MM-DD HH24:MI:SS.US BC";
        for (spelt, template, read) in TEXTS {
            let when = eval_postgres_function(F::MomentRead, &[text(spelt), text(template)]);
            let found = when.and_then(|when| shaped(when, shown));
            assert_eq!(found, Ok(text(read)), "{spelt} by {template}");
        }
    }

    #[test]
    fn what_no_template_reads_is_refused() {
        for (spelt, template) in [
            ("2026-13-01", "YYYY-MM-DD"),
            ("2026-02-30", "YYYY-MM-DD"),
            ("2026-367", "YYYY-DDD"),
            ("25:00", "HH24:MI"),
            ("10:60", "HH24:MI"),
            ("86400", "SSSS"),
            ("2026-366", "YYYY-DDD"),
            ("300000", "YYYY"),
            ("16", "TZH"),
        ] {
            let read = eval_postgres_function(F::DateRead, &[text(spelt), text(template)]);
            let said = format!("date/time field value out of range: \"{spelt}\"");
            assert_eq!(crate::wrong::said(read), said, "{spelt} by {template}");
        }
        for (spelt, template, said) in [
            ("13", "HH12", "hour \"13\" is invalid for the 12-hour clock"),
            ("0", "HH12", "hour \"0\" is invalid for the 12-hour clock"),
            ("abcde", "YYYY", "invalid value \"abcd\" for \"YYYY\""),
            ("x", "yyyy", "invalid value \"x\" for \"yyyy\""),
            ("2026-W1", "YYYY-IW", "invalid value \"W1\" for \"IW\""),
            ("Foo bar", "Mon", "invalid value \"Foo\" for \"Mon\""),
            ("Jux", "MONTH", "invalid value \"Jux\" for \"MONTH\""),
            ("12 xx", "HH24 am", "invalid value \"xx\" for \"am\""),
            (
                "99999999999",
                "J",
                "value for \"J\" in source string is out of range",
            ),
        ] {
            let read = eval_postgres_function(F::DateRead, &[text(spelt), text(template)]);
            assert_eq!(crate::wrong::said(read), said, "{spelt} by {template}");
        }
        for (spelt, template) in [("2026-1", "Y,YYY"), ("UTC", "TZ")] {
            let read = eval_postgres_function(F::DateRead, &[text(spelt), text(template)]);
            let refused = Err(ExprEvaluationError::InvalidValue);
            assert_eq!(read, refused, "{spelt} by {template}");
        }
        let day = eval_postgres_function(F::DateRead, &[text("2026-01-02"), text("YYYY-MM-DD")]);
        assert_eq!(day, Ok(Value::Date(20_455)));
    }

    #[test]
    fn an_age_is_of_months_and_what_is_left() {
        for (end, start, (months, micros)) in [
            (
                "2023-08-28 02:18:44.250000",
                "2024-09-12 14:14:17.250000",
                (-12, -1_338_933_000_000),
            ),
            (
                "2025-08-21 01:18:06.123456",
                "2020-01-23 22:10:39.123456",
                (66, 2_430_447_000_000),
            ),
            (
                "2000-09-22 18:21:14.250000",
                "0001-04-28 09:41:02.250000",
                (23_992, 2_104_812_000_000),
            ),
            (
                "2025-07-28 03:12:10.000000",
                "0900-05-16 09:22:50.000000",
                (13_502, 1_014_560_000_000),
            ),
            (
                "2021-01-28 16:51:27.123456",
                "0001-04-15 00:05:43.000000",
                (24_237, 1_183_544_123_456),
            ),
            (
                "1999-05-14 21:52:35.123456",
                "2023-05-28 06:27:51.250000",
                (-288, -1_154_116_126_544),
            ),
            (
                "1999-11-26 00:20:05.123456",
                "2025-10-22 11:58:28.250000",
                (-310, -2_288_303_126_544),
            ),
            (
                "2023-07-14 22:27:21.000000",
                "0001-10-26 23:44:19.000000",
                (24_260, 1_636_982_000_000),
            ),
            (
                "2025-03-10 12:22:02.123456",
                "2026-02-28 11:09:07.250000",
                (-11, -1_550_825_126_544),
            ),
            (
                "2022-06-06 11:51:55.123456",
                "2020-04-13 03:19:54.000000",
                (25, 2_017_921_123_456),
            ),
            (
                "2020-08-28 15:05:18.000000",
                "2023-10-28 22:47:11.250000",
                (-38, -27_713_250_000),
            ),
            (
                "0900-08-06 11:03:22.250000",
                "2024-03-13 02:47:28.000000",
                (-13_483, -575_045_750_000),
            ),
            (
                "2020-11-02 06:00:04.000000",
                "2022-06-22 19:45:20.123456",
                (-19, -1_777_516_123_456),
            ),
            (
                "2024-05-02 11:33:16.000000",
                "2023-10-18 06:59:52.123456",
                (6, 1_312_403_876_544),
            ),
        ] {
            let age = eval_postgres_function(F::Age, &[moment(end), moment(start)]);
            let made = Value::Duration(months, micros * 1_000);
            assert_eq!(age, Ok(made), "from {start} to {end}");
        }
    }
}
