//! Dates and times as PostgreSQL reads them: `Jan 5, 2026`, `1/5/2026`, `20260105 1020`, `3:04 PM`.
//! The seconds may be missing, a zone may be of hours alone or a short name, a date alone is its
//! midnight, and a type without a zone or a time passes over one.

use crate::ast::ValueType;
use crate::value::temporal::{days_to_ymd, ymd_to_days};

/// `spelt` as GQL spells a `declared`, a type of dates and times, unless it does already.
pub(super) fn read(spelt: &str, declared: &ValueType) -> Option<String> {
    let Said { date, time, zone } = match declared {
        // Six digits are a time where one is asked for, and else a date.
        ValueType::Time | ValueType::LocalTime { .. } | ValueType::ZonedTime { .. }
            if spelt.trim().len() == 6 && is_digits(spelt.trim()) =>
        {
            Said {
                date: None,
                time: Time::of_digits(spelt.trim()),
                zone: None,
            }
        }
        _ => Said::of(spelt)?,
    };
    let with_zone = |time: String| format!("{time}{}", zone.unwrap_or_default());
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "the caller names the types of dates and times"
    )]
    let read = match declared {
        // The time says nothing of the day, but has to be one.
        ValueType::Date if time.as_ref().is_none_or(Time::is_of_a_day) => date?.written(),
        ValueType::Time | ValueType::LocalTime { .. } => time?.written(),
        ValueType::ZonedTime { .. } => with_zone(time?.written()),
        ValueType::LocalDateTime { .. } | ValueType::Timestamp => moment(date?, time)?,
        ValueType::DateTime | ValueType::ZonedDateTime { .. } => with_zone(moment(date?, time)?),
        _ => return None,
    };
    (read != spelt).then_some(read)
}

/// Whether `spelt`, a date and a time, says what zone the time is of.
#[must_use]
pub fn says_zone(spelt: &str) -> bool {
    Said::of(spelt).is_some_and(|said| said.date.is_some() && said.zone.is_some())
}

/// `date` and `time`, or its midnight. The end of a day is the midnight of the next.
fn moment(date: Date, time: Option<Time>) -> Option<String> {
    let time = time.unwrap_or_default();
    let (date, time) = if time.is_end() {
        (date.next()?, Time::default())
    } else {
        (date, time)
    };
    Some(format!("{} {}", date.written(), time.written()))
}

/// The names of the months, of which the first three letters are enough.
const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// The names of the days of a week and what is short for them, which say nothing beside a date.
const WEEKDAYS: &[&str] = &[
    "monday",
    "mon",
    "tuesday",
    "tue",
    "tues",
    "wednesday",
    "wed",
    "weds",
    "thursday",
    "thu",
    "thur",
    "thurs",
    "friday",
    "fri",
    "saturday",
    "sat",
    "sunday",
    "sun",
];

/// The short names of zones that PostgreSQL knows by itself and that are in use most, and their
/// offsets. Those that zones share, such as `ist`, are not here.
const ZONES: &[(&str, &str)] = &[
    ("z", "Z"),
    ("utc", "Z"),
    ("gmt", "Z"),
    ("est", "-05:00"),
    ("edt", "-04:00"),
    ("cst", "-06:00"),
    ("cdt", "-05:00"),
    ("mst", "-07:00"),
    ("mdt", "-06:00"),
    ("pst", "-08:00"),
    ("pdt", "-07:00"),
    ("bst", "+01:00"),
    ("cet", "+01:00"),
    ("cest", "+02:00"),
    ("jst", "+09:00"),
    ("kst", "+09:00"),
];

/// A day of the calendar.
struct Date {
    /// With its sign, as it is written, or of four digits or more.
    year: String,
    month: String,
    day: String,
}

impl Date {
    /// As GQL has it.
    fn written(&self) -> String {
        let Self { year, month, day } = self;
        format!("{year:0>4}-{month:0>2}-{day:0>2}")
    }

    /// The day after it.
    fn next(&self) -> Option<Self> {
        let (year, month, day) = (&self.year, &self.month, &self.day);
        let days = ymd_to_days(year.parse().ok()?, month.parse().ok()?, day.parse().ok()?)?;
        Some(Self::of_days(days.checked_add(1)?))
    }

    /// The one so many `days` after the first of 1970.
    fn of_days(days: i32) -> Self {
        let (year, month, day) = days_to_ymd(days);
        Self {
            year: if year < 0 {
                format!("-{:04}", year.unsigned_abs())
            } else {
                format!("{year:04}")
            },
            month: month.to_string(),
            day: day.to_string(),
        }
    }

    /// The same with the century of a year of two digits, from 1970 to 2069.
    fn in_full(self) -> Self {
        let Self { year, month, day } = self;
        let year = match year.len() {
            1 => format!("200{year}"),
            2 if year.as_str() < "70" => format!("20{year}"),
            2 => format!("19{year}"),
            _ => year,
        };
        Self { year, month, day }
    }

    /// The one of a `year` that is counted back from the first, which GQL counts from 0.
    fn before_christ(self) -> Option<Self> {
        let year = match self.year.parse::<u32>().ok()?.checked_sub(1)? {
            0 => String::from("0000"),
            year => format!("-{year:04}"),
        };
        Some(Self { year, ..self })
    }
}

/// A time of day.
#[derive(Default)]
struct Time {
    hour: String,
    minute: String,
    /// With its fraction.
    second: String,
}

impl Time {
    /// What `spelt`, `hours:minutes[:seconds]`, is.
    fn of(spelt: &str) -> Option<Self> {
        let mut parts = spelt.splitn(3, ':').map(str::to_owned);
        Some(Self {
            hour: parts.next()?,
            minute: parts.next()?,
            second: parts.next().unwrap_or_default(),
        })
    }

    /// What `digits`, of hours, minutes and maybe seconds, are.
    fn of_digits(digits: &str) -> Option<Self> {
        let (hour, rest) = digits.split_at_checked(2)?;
        let (minute, second) = rest.split_at_checked(2)?;
        Some(Self {
            hour: hour.to_owned(),
            minute: minute.to_owned(),
            second: second.to_owned(),
        })
    }

    /// As GQL has it.
    fn written(&self) -> String {
        let (whole, fraction) = match self.second.split_once('.') {
            Some((whole, fraction)) => (whole, format!(".{fraction}")),
            None => (self.second.as_str(), String::new()),
        };
        let Self { hour, minute, .. } = self;
        format!("{hour:0>2}:{minute:0>2}:{whole:0>2}{fraction}")
    }

    /// Whether a day has such a time.
    fn is_of_a_day(&self) -> bool {
        let (second, _) = self.second.split_once('.').unwrap_or((&self.second, ""));
        let parts = [(self.hour.as_str(), 24), (&self.minute, 60), (second, 60)];
        // One that is not said is 0.
        let mut parts = parts.iter().filter(|(part, _)| !part.is_empty());
        self.is_end() || parts.all(|(part, most)| part.parse().is_ok_and(|part: u32| part < *most))
    }

    /// The next minute, if this is the second 60 of one.
    fn past_leap(&self) -> Option<Self> {
        let (hour, minute): (u32, u32) = (self.hour.parse().ok()?, self.minute.parse().ok()?);
        if self.second != "60" {
            return None;
        }
        let (hour, minute) = match minute {
            0..59 => (hour, minute.checked_add(1)?),
            59 => (hour.checked_add(1)?, 0),
            _ => return None,
        };
        Some(Self {
            hour: hour.to_string(),
            minute: minute.to_string(),
            second: String::new(),
        })
    }

    /// Whether it is the end of the day.
    fn is_end(&self) -> bool {
        let time = self.written();
        let time = time.strip_prefix("24:00:00");
        time.is_some_and(|fraction| fraction.trim_matches(['.', '0']).is_empty())
    }

    /// The same of the `half` of a day that it is in.
    fn in_half(self, half: Half) -> Option<Self> {
        let hour: u32 = self.hour.parse().ok()?;
        let hour = match (half, hour) {
            (Half::Morning, 12) => 0,
            (Half::Morning, 0..=11) | (Half::Afternoon, 12) => hour,
            (Half::Afternoon, 0..=11) => hour.checked_add(12)?,
            _ => return None,
        };
        Some(Self {
            hour: hour.to_string(),
            ..self
        })
    }
}

/// A half of a day.
#[derive(Clone, Copy)]
enum Half {
    /// `AM`
    Morning,
    /// `PM`
    Afternoon,
}

/// The parts of a date and a time that a text says.
struct Said {
    date: Option<Date>,
    time: Option<Time>,
    /// As GQL has it.
    zone: Option<String>,
}

impl Said {
    fn of(spelt: &str) -> Option<Self> {
        let spelt = spelt.trim().to_ascii_lowercase();
        if spelt == "epoch" {
            return Some(Self {
                date: Some(Date::of_days(0)),
                time: Some(Time::default()),
                zone: Some(String::from("Z")),
            });
        }
        let mut reading = Reading::default();
        let words = spelt.split(|letter: char| letter.is_ascii_whitespace() || letter == ',');
        for word in words.filter(|word| !word.is_empty()) {
            // The `T` of ISO 8601 stands between digits.
            match word.split_once('t') {
                Some((date, time)) if is_digit_at_either_end(date) && begins_with_digit(time) => {
                    reading.word(date)?;
                    reading.word(time)?;
                }
                _ => reading.word(word)?,
            }
        }
        reading.said()
    }
}

/// Whether `word` begins and ends with a digit, but for its sign.
fn is_digit_at_either_end(word: &str) -> bool {
    let word = word.trim_start_matches('-');
    begins_with_digit(word) && word.ends_with(|letter: char| letter.is_ascii_digit())
}

fn begins_with_digit(word: &str) -> bool {
    word.starts_with(|letter: char| letter.is_ascii_digit())
}

fn is_digits(word: &str) -> bool {
    !word.is_empty() && word.bytes().all(|letter| letter.is_ascii_digit())
}

/// What the words of a text have said so far.
#[derive(Default)]
struct Reading {
    date: Option<Date>,
    /// The number of a month that is named.
    month: Option<String>,
    /// The numbers beside a month that is named.
    numbers: Vec<String>,
    time: Option<Time>,
    zone: Option<String>,
    half: Option<Half>,
    era: Option<Era>,
}

/// Which way years are counted.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    /// `AD`
    Common,
    /// `BC`
    Before,
}

/// Puts `value` where there is none yet.
fn once<T>(place: &mut Option<T>, value: T) -> Option<()> {
    place.replace(value).is_none().then_some(())
}

impl Reading {
    /// Whether a zone may come next: after a time of day, or a day, whose midnight it is of.
    fn may_have_zone(&self) -> bool {
        let is_day = self.date.is_some() || (self.month.is_some() && self.numbers.len() == 2);
        is_day || self.time.is_some()
    }

    /// Reads `word`, which is in lower case.
    fn word(&mut self, word: &str) -> Option<()> {
        match word {
            "am" => return once(&mut self.half, Half::Morning),
            "pm" => return once(&mut self.half, Half::Afternoon),
            "bc" => return once(&mut self.era, Era::Before),
            "ad" => return once(&mut self.era, Era::Common),
            word if WEEKDAYS.contains(&word) => return Some(()),
            _ => {}
        }
        if self.may_have_zone() && word.starts_with(['+', '-']) {
            return once(&mut self.zone, offset(word)?);
        }
        if word.contains(':') {
            return self.clock(word);
        }
        if let Some(month) = month(word) {
            return once(&mut self.month, month);
        }
        if let Some((_, offset)) = ZONES.iter().find(|(name, _)| *name == word) {
            let zone = self.may_have_zone().then(|| (*offset).to_owned())?;
            return once(&mut self.zone, zone);
        }
        if is_digits(word) {
            return self.digits(word);
        }
        if let Some(count) = word.strip_prefix('j').filter(|count| is_digits(count)) {
            // The days of astronomers, of which 2440588 is the first of 1970.
            let days = count.parse::<i32>().ok()?.checked_sub(2_440_588)?;
            return once(&mut self.date, Date::of_days(days));
        }
        let end = word.find(['z', '+']);
        if let Some((before, zone)) = end.and_then(|end| word.split_at_checked(end)) {
            // `102030z`, `2026-01-05+09`
            self.word(before)?;
            let zone = self.may_have_zone().then(|| offset(zone))?;
            return once(&mut self.zone, zone?);
        }
        self.dated(word)
    }

    /// Reads a time of day, which its half of the day or its zone may follow.
    fn clock(&mut self, word: &str) -> Option<()> {
        let end = word.find(|letter: char| !letter.is_ascii_digit() && !":.".contains(letter));
        let (time, rest) = word.split_at_checked(end.unwrap_or(word.len()))?;
        once(&mut self.time, Time::of(time)?)?;
        match rest {
            "" => Some(()),
            "am" | "pm" => self.word(rest),
            zone => once(&mut self.zone, offset(zone)?),
        }
    }

    /// Reads a number: a whole date, a time of day after one, or a year or a day beside a month
    /// that is named.
    fn digits(&mut self, word: &str) -> Option<()> {
        if self.date.is_some() || (self.month.is_some() && self.numbers.len() == 2) {
            let time = matches!(word.len(), 4 | 6).then(|| Time::of_digits(word));
            return once(&mut self.time, time.flatten()?);
        }
        if self.month.is_none() && self.numbers.is_empty() {
            let year = match word.len() {
                8 => word.get(..4)?.to_owned(),
                6 => word.get(..2)?.to_owned(),
                _ => return self.number(word),
            };
            let rest = word.get(word.len().checked_sub(4)?..)?;
            let (month, day) = rest.split_at_checked(2)?;
            return once(
                &mut self.date,
                Date {
                    year,
                    month: month.to_owned(),
                    day: day.to_owned(),
                },
            );
        }
        self.number(word)
    }

    fn number(&mut self, word: &str) -> Option<()> {
        self.numbers.push(word.to_owned());
        (self.numbers.len() <= 2).then_some(())
    }

    /// Reads a date whose parts `-`, `/` or `.` stand between: a year of more than two digits, a
    /// month and a day, or a month, a day and a year.
    fn dated(&mut self, word: &str) -> Option<()> {
        let (sign, plain) = word
            .strip_prefix('-')
            .map_or(("", word), |rest| ("-", rest));
        let between = plain.find(['-', '/', '.'])?;
        let between = plain.get(between..)?.chars().next()?;
        let parts: Vec<_> = plain.split(between).collect();
        if let [year, day] = parts.as_slice()
            && year.len() > 2
            && day.len() == 3
            && sign.is_empty()
        {
            let first = ymd_to_days(year.parse().ok()?, 1, 1)?;
            let day: i32 = is_digits(day).then(|| day.parse().ok())??;
            let day = (1..=366).contains(&day).then_some(day)?;
            let date = Date::of_days(first.checked_add(day)?.checked_sub(1)?);
            return once(&mut self.date, date);
        }
        let [first, second, third] = parts.as_slice() else {
            return None;
        };
        if let Some(part) = parts.iter().find_map(|part| month(part)) {
            once(&mut self.month, part)?;
            let numbers = parts.iter().filter(|part| is_digits(part));
            return numbers.map(|number| self.number(number)).collect();
        }
        if !parts.iter().all(|part| is_digits(part)) {
            return None;
        }
        let [year, month, day] = if first.len() > 2 {
            [format!("{sign}{first}"), (*second).into(), (*third).into()]
        } else if sign.is_empty() {
            [(*third).to_owned(), (*first).into(), (*second).into()]
        } else {
            return None;
        };
        once(&mut self.date, Date { year, month, day })
    }

    /// What all the words say.
    fn said(self) -> Option<Said> {
        let Self {
            mut date,
            month,
            numbers,
            mut time,
            zone,
            half,
            era,
        } = self;
        match (month, <[String; 2]>::try_from(numbers)) {
            (Some(month), Ok([one, other])) => {
                let (year, day) = if one.len() > 2 {
                    (one, other)
                } else {
                    (other, one)
                };
                once(&mut date, Date { year, month, day })?;
            }
            (None, Err(numbers)) if numbers.is_empty() => {}
            // A time alone may be of digits only.
            (None, Err(numbers)) => {
                let [digits] = numbers.as_slice() else {
                    return None;
                };
                let whole = digits.len() == 4 && date.is_none();
                once(&mut time, whole.then(|| Time::of_digits(digits))??)?;
            }
            (Some(_), Err(_)) | (None, Ok(_)) => return None,
        }
        time = time.map(|time| time.past_leap().unwrap_or(time));
        if let Some(half) = half {
            time = Some(time?.in_half(half)?);
        }
        date = match era {
            Some(Era::Before) => Some(date?.before_christ()?),
            Some(Era::Common) => Some(date?),
            None => date.map(Date::in_full),
        };
        Some(Said { date, time, zone })
    }
}

/// The number of the month that `word` names.
fn month(word: &str) -> Option<String> {
    let is_it = |name: &&str| {
        let short = word == "sept" && name.starts_with("sept");
        *name == word || short || (word.len() == 3 && name.starts_with(word))
    };
    let place = MONTHS.iter().position(is_it)?;
    Some(place.checked_add(1)?.to_string())
}

/// The offset `spelt`, with the minutes, as GQL has it.
fn offset(spelt: &str) -> Option<String> {
    if let Some((_, offset)) = ZONES.iter().find(|(name, _)| *name == spelt) {
        return Some((*offset).to_owned());
    }
    let sign = spelt.get(..1).filter(|sign| matches!(*sign, "+" | "-"))?;
    let digits = spelt.get(1..)?;
    Some(match digits.split_once(':') {
        Some((hours, minutes)) => format!("{sign}{hours:0>2}:{minutes}"),
        None if !is_digits(digits) => return None,
        None => match digits.len() {
            1 | 2 => format!("{sign}{digits:0>2}:00"),
            4 => {
                let (hours, minutes) = digits.split_at_checked(2)?;
                format!("{sign}{hours}:{minutes}")
            }
            _ => return None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::{read, says_zone};
    use crate::parser::parse_value_type;

    #[test]
    fn a_text_is_spelt_as_gql_has_it() {
        for (declared, spelt, whole) in [
            ("DATE", "2026-01-02 03:04:05+09", "2026-01-02"),
            ("DATE", "2026-01-02 24:00", "2026-01-02"),
            ("DATE", "2026-01-02 23:59:60", "2026-01-02"),
            ("DATE", "2026-01-02 +09", "2026-01-02"),
            ("DATE", "2026-01-02+09", "2026-01-02"),
            ("DATE", "2026-01-02 est", "2026-01-02"),
            ("DATE", "2026-01-02Z", "2026-01-02"),
            (
                "ZONED DATETIME",
                "Jan 2 2026 -05",
                "2026-01-02 00:00:00-05:00",
            ),
            ("ZONED DATETIME", "20260102+09", "2026-01-02 00:00:00+09:00"),
            ("DATE", "2026-1-5", "2026-01-05"),
            ("DATE", "0044-3-15 BC", "-0043-03-15"),
            ("DATE", "0001-12-31 BC", "0000-12-31"),
            (
                "LOCAL DATETIME",
                "0044-03-15 10:00 bc",
                "-0043-03-15 10:00:00",
            ),
            ("DATE", "-0044-3-15", "-0044-03-15"),
            ("LOCAL DATETIME", "2026-1-05 3:04", "2026-01-05 03:04:00"),
            ("LOCAL TIME", "03:04", "03:04:00"),
            ("LOCAL TIME", "2026-01-02 03:04:05.5Z", "03:04:05.5"),
            ("ZONED TIME", "03:04+09", "03:04:00+09:00"),
            ("LOCAL DATETIME", "2026-01-02", "2026-01-02 00:00:00"),
            (
                "LOCAL DATETIME",
                "2026-01-02T03:04:05-0330",
                "2026-01-02 03:04:05",
            ),
            ("ZONED DATETIME", "2026-01-02", "2026-01-02 00:00:00"),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04:05-0330",
                "2026-01-02 03:04:05-03:30",
            ),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04:05 +09",
                "2026-01-02 03:04:05+09:00",
            ),
            (
                "ZONED DATETIME",
                "2026-01-02 03:04z",
                "2026-01-02 03:04:00Z",
            ),
        ] {
            let declared = parse_value_type(declared).unwrap();
            let read = read(spelt, &declared);
            assert_eq!(read.as_deref(), Some(whole), "{spelt}");
        }
    }

    #[test]
    fn a_date_is_written_in_many_ways() {
        let date = parse_value_type("DATE").unwrap();
        for spelt in [
            "Jan 5, 2026",
            "january 5 2026",
            "5 Jan 2026",
            "5-Jan-2026",
            "2026-Jan-05",
            "Jan-05-26",
            "2026 Jan 5",
            "Mon, 5 Jan 26",
            "20260105",
            "260105",
            "1/5/2026",
            "1/5/26",
            "1-5-2026",
            "1.5.2026",
            "2026/1/5",
            "2026-005",
            " 2026-1-5 AD",
        ] {
            assert_eq!(read(spelt, &date).as_deref(), Some("2026-01-05"), "{spelt}");
        }
        for (spelt, whole) in [
            ("1/5/70", "1970-01-05"),
            ("1/5/69", "2069-01-05"),
            ("1/5/07", "2007-01-05"),
            ("Sept 5 2026", "2026-09-05"),
            ("Jan 5 44 BC", "-0043-01-05"),
            ("1/5/44 BC", "-0043-01-05"),
            ("2024-366", "2024-12-31"),
            ("J2451187", "1999-01-08"),
            ("epoch", "1970-01-01"),
        ] {
            assert_eq!(read(spelt, &date).as_deref(), Some(whole), "{spelt}");
        }
        for spelt in [
            "",
            "Jan 2026",
            "Jan 5",
            "Foo 5 2026",
            "5",
            "12 5",
            "Monday",
            "2026-W01",
            "2026-000",
            "2026-367",
            "-1-5-2026",
            "1/5",
            "1/5/2026/7",
            "1/x/2026",
            "Jan Feb 2026",
            "Jan 1 2 26",
            "0-Jan-Jan",
            "2026-01-05 2026-01-06",
            "0000-01-05 BC",
            "2026-01-05 25:00",
            "2026-01-05 24:30",
            "2026-01-05 10:60",
            "2026-01-05 10:20:61",
            "2026-01-05 +09 +08",
            "2026-01-05-09",
            "+09",
            "est",
        ] {
            assert_eq!(read(spelt, &date), None, "{spelt}");
        }
    }

    #[test]
    fn a_time_is_written_in_many_ways() {
        let moment = parse_value_type("ZONED DATETIME").unwrap();
        for (spelt, whole) in [
            ("Mon, 05 Jan 2026 10:20:30 GMT", "2026-01-05 10:20:30Z"),
            ("Mon Jan  5 10:20:30.25 2026", "2026-01-05 10:20:30.25"),
            ("5 january 2026 3:04 PM", "2026-01-05 15:04:00"),
            ("2026-01-05 12:20am -5", "2026-01-05 00:20:00-05:00"),
            ("2026-01-05 12:20 pm EST", "2026-01-05 12:20:00-05:00"),
            ("20260105 1020", "2026-01-05 10:20:00"),
            ("20260105T102030Z", "2026-01-05 10:20:30Z"),
            ("20260105t102030+0930", "2026-01-05 10:20:30+09:30"),
            ("Jan 5 2026 1020", "2026-01-05 10:20:00"),
            ("2026-1-5 1:2:3", "2026-01-05 01:02:03"),
            ("2026-01-05,10:20", "2026-01-05 10:20:00"),
            ("2025-12-31 24:00", "2026-01-01 00:00:00"),
            ("2025-12-31 24:00:00.0+9:30", "2026-01-01 00:00:00+09:30"),
            ("2025-12-31 23:59:60", "2026-01-01 00:00:00"),
            ("2025-12-31 10:20:60", "2025-12-31 10:21:00"),
            ("2026-01-05 10:20 +09:00", "2026-01-05 10:20:00+09:00"),
            ("epoch", "1970-01-01 00:00:00Z"),
        ] {
            assert_eq!(read(spelt, &moment).as_deref(), Some(whole), "{spelt}");
        }
        let time = parse_value_type("LOCAL TIME").unwrap();
        for (spelt, whole) in [
            ("1:2", "01:02:00"),
            ("1020", "10:20:00"),
            ("102030", "10:20:30"),
            ("10:20 pm", "22:20:00"),
            ("12:00 am", "00:00:00"),
        ] {
            assert_eq!(read(spelt, &time).as_deref(), Some(whole), "{spelt}");
        }
        for spelt in [
            "2026-01-05 13:00 pm",
            "2026-01-05 10",
            "2026-01-05 1:2 3:4",
            "2026-01-05 am",
            "2026-01-05 10:20 am pm",
            "2026-01-05 10:20 Asia/Tokyo",
            "2026-01-05 10:20 +123",
            "2026-01-05 10:20 +x",
            "2026-01-05 10:20Z Z",
            "2026-01-05 Z Z",
            "2026-01-05Z+x",
        ] {
            assert_eq!(read(spelt, &moment), None, "{spelt}");
        }
    }

    #[test]
    fn a_zone_follows_a_time() {
        for (spelt, says) in [
            ("2026-01-02 03:04+09", true),
            ("2026-01-02T03:04:05.5-03:30", true),
            (" 2026-01-02 03:04 Z ", true),
            ("Mon, 05 Jan 2026 10:20:30 GMT", true),
            ("epoch", true),
            ("03:04+09", false),
            ("2026-01-02 03:04", false),
            ("2026-01-02", false),
            ("-0044-01-02 03:04", false),
            ("0044-01-02 03:04 BC", false),
        ] {
            assert_eq!(says_zone(spelt), says, "{spelt}");
        }
    }

    #[test]
    fn what_gql_reads_or_nobody_does_is_left() {
        for (declared, spelt) in [
            ("DATE", "2026-01-02"),
            ("DATE", "03:04"),
            ("LOCAL TIME", "03:04:05"),
            ("LOCAL TIME", "2026-01-02"),
            ("ZONED TIME", "2026-01-02"),
            ("LOCAL DATETIME", "03:04:05"),
            ("ZONED DATETIME", "03:04:05"),
            ("ZONED DATETIME", "2026-01-02 03:04:05+09:00"),
        ] {
            let kind = parse_value_type(declared).unwrap();
            assert_eq!(read(spelt, &kind), None, "{spelt} as {declared}");
        }
    }
}
