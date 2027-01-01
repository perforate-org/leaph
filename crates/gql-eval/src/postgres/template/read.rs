//! What a text says by a template.

use leaph_gql::value::temporal::ymd_to_days;

use super::{
    DAYS, HOUR, JULIAN, Letters, MONTHS, PATTERNS, Pattern, Piece, ROMAN, SECOND, Width, pieces,
};
use crate::postgres::INVALID;
use crate::postgres::when::iso_day_of_week;
use crate::scalar::ExprEvaluationError;
use crate::temporal::Moment;
use crate::wrong::Unknown;

/// What is read of a date and time, as far as the text says it.
#[derive(Default)]
struct Said {
    year: Option<i64>,
    century: Option<i64>,
    era: Option<Era>,
    month: Option<i64>,
    day: Option<i64>,
    day_of_year: Option<i64>,
    iso_year: Option<i64>,
    iso_week: Option<i64>,
    iso_day: Option<i64>,
    julian: Option<i64>,
    hour: Option<i64>,
    hour_of_half: Option<i64>,
    half: Option<Half>,
    minute: Option<i64>,
    second: Option<i64>,
    nanos: Option<i64>,
    second_of_day: Option<i64>,
    zone_hour: Option<i64>,
    zone_minute: Option<i64>,
}

#[derive(Clone, Copy)]
enum Era {
    Before,
    After,
}

#[derive(Clone, Copy)]
enum Half {
    Morning,
    Afternoon,
}

/// What is left to read of a text.
struct Rest<'a>(&'a str);

impl Rest<'_> {
    fn skip_blanks(&mut self) {
        self.0 = self.0.trim_start();
    }

    /// Passes over what stands for the letter of a template: of a blank or a mark any others, or
    /// none, and of a letter another. A sign is left for a zone that is `next`.
    fn pass(&mut self, letter: char, next: Option<&Piece>) {
        let is_mark = |letter: char| letter.is_ascii_punctuation() || letter.is_whitespace();
        if is_mark(letter) {
            self.skip_blanks();
            let is_zone = matches!(
                next,
                Some(Piece::Of {
                    pattern: Pattern::ZoneHour,
                    ..
                })
            );
            let is_kept = |next: char| is_zone && next != letter && matches!(next, '+' | '-');
            let mut next = self.0.chars().next().into_iter();
            if let Some(next) = next.find(|next| is_mark(*next) && !is_kept(*next)) {
                self.skip(next);
            }
        } else if let Some(next) = self.0.chars().next() {
            self.skip(next);
        }
    }

    fn skip(&mut self, letter: char) {
        self.0 = self.0.get(letter.len_utf8()..).unwrap_or_default();
    }

    /// A number of `most` digits, or of all that there are, as `pattern` has one.
    fn number(
        &mut self,
        most: Option<usize>,
        (pattern, letters): Spelt,
    ) -> Result<i64, ExprEvaluationError> {
        let (is_below, digits) = match self.0.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, self.0.strip_prefix('+').unwrap_or(self.0)),
        };
        let digits = digits
            .find(|letter: char| !letter.is_ascii_digit())
            .map_or(digits, |end| digits.get(..end).unwrap_or_default());
        let digits = most.and_then(|most| digits.get(..most)).unwrap_or(digits);
        let number = digits.parse::<i32>().map_err(|_| {
            let spelt = spelt((pattern, letters));
            if digits.is_empty() {
                let most = super::read::digits(pattern).unwrap_or(1);
                let found = self.0.chars().take(most).collect();
                return Unknown::Figure(found, spelt).error();
            }
            Unknown::Great(spelt).error()
        })?;
        let signed = self.0.len() - self.0.trim_start_matches(['-', '+']).len();
        self.0 = self.0.get(signed + digits.len()..).unwrap_or_default();
        Ok(i64::from(if is_below { -number } else { number }))
    }

    /// The place in `names`, from 1, of the one that is next: the longest of several.
    fn name(
        &mut self,
        names: impl Iterator<Item = &'static str>,
        of: Spelt,
    ) -> Result<i64, ExprEvaluationError> {
        let found = (1..).zip(names).filter_map(|(place, name)| {
            super::after(self.0, name).map(|rest| (name.len(), place, rest))
        });
        let found = found.max_by_key(|(length, _, _)| *length);
        let (_, place, rest) = found.ok_or_else(|| {
            let word = self.0.split_whitespace().next().unwrap_or_default();
            Unknown::Word(word.to_owned(), spelt(of)).error()
        })?;
        self.0 = rest;
        Ok(place)
    }
}

/// A pattern and how its letters are.
type Spelt = (Pattern, Letters);

/// It as a template has it.
fn spelt((pattern, letters): Spelt) -> String {
    let mut all = PATTERNS.iter();
    let of = all.find(|(_, one)| *one == pattern);
    let name = of.map_or("", |(name, _)| *name);
    match letters {
        Letters::Upper => name.to_owned(),
        Letters::Lower => name.to_ascii_lowercase(),
        Letters::Capital => {
            let (first, rest) = name.split_at_checked(1).unwrap_or((name, ""));
            format!("{first}{}", rest.to_ascii_lowercase())
        }
    }
}

/// The first three letters of each of `names`.
fn short(names: &'static [&'static str]) -> impl Iterator<Item = &'static str> {
    names.iter().map(|name| name.get(..3).unwrap_or(name))
}

/// The moment that `text` says by `template`, on a clock of UTC. What it does not say is the first
/// that there is.
pub(in crate::postgres) fn read(text: &str, template: &str) -> Result<Moment, ExprEvaluationError> {
    let mut said = Said::default();
    let mut rest = Rest(text);
    let pieces = pieces(template);
    for (place, piece) in (1..).zip(&pieces) {
        match piece {
            // A text that has ended says no more.
            _ if rest.0.trim_start().is_empty() => break,
            Piece::Letter(letter) => rest.pass(*letter, pieces.get(place)),
            Piece::Quoted(_) => {
                if let Some(next) = rest.0.chars().next() {
                    rest.skip(next);
                }
            }
            Piece::Of {
                pattern,
                width,
                letters,
                ending,
            } => {
                rest.skip_blanks();
                let is_followed = match pieces.get(place) {
                    Some(Piece::Letter(letter) | Piece::Quoted(letter)) => letter.is_ascii_digit(),
                    Some(Piece::Of { pattern, .. }) => digits(*pattern).is_some(),
                    None => false,
                };
                let most = digits(*pattern).filter(|_| is_followed && *width == Width::Filled);
                said.read((*pattern, *letters), &mut rest, most)?;
                if *ending != super::Ending::None {
                    rest.0 = rest.0.get(2..).unwrap_or_default();
                }
            }
        }
    }
    said.moment(text)
}

/// How many digits `pattern` has, if it is a number.
const fn digits(pattern: Pattern) -> Option<usize> {
    Some(match pattern {
        Pattern::Year(digits) | Pattern::IsoYear(digits) | Pattern::Fraction(digits) => digits,
        Pattern::Century
        | Pattern::Month
        | Pattern::WeekOfYear
        | Pattern::IsoWeek
        | Pattern::Day
        | Pattern::Hour
        | Pattern::HourOfHalf
        | Pattern::Minute
        | Pattern::Second
        | Pattern::ZoneHour
        | Pattern::ZoneMinute => 2,
        Pattern::DayOfYear | Pattern::IsoDayOfYear => 3,
        Pattern::Quarter | Pattern::WeekOfMonth | Pattern::DayOfWeek | Pattern::IsoDayOfWeek => 1,
        Pattern::Julian => 7,
        Pattern::YearApart | Pattern::SecondOfDay => 5,
        _ => return None,
    })
}

/// The year that the last digits of one, `year`, are of: one near 2020.
const fn whole_year(year: i64) -> i64 {
    match year {
        0..=69 | 100..=519 => 2_000 + year,
        70..=99 => 1_900 + year,
        520..=999 => 1_000 + year,
        _ => year,
    }
}

/// The last year that a moment may be of.
const LAST_YEAR: i64 = 294_276;

impl Said {
    fn read(
        &mut self,
        of: Spelt,
        rest: &mut Rest<'_>,
        most: Option<usize>,
    ) -> Result<(), ExprEvaluationError> {
        let (pattern, _) = of;
        let of_year = |rest: &mut Rest<'_>, digits: usize| {
            let before = rest.0.len();
            let year = rest.number(most, of)?;
            let is_whole = digits == 4 || before - rest.0.len() >= 4;
            Ok(if is_whole { year } else { whole_year(year) })
        };
        let field = match pattern {
            Pattern::Year(digits) => {
                self.year = Some(of_year(rest, digits)?);
                return Ok(());
            }
            Pattern::IsoYear(digits) => {
                self.iso_year = Some(of_year(rest, digits)?);
                return Ok(());
            }
            Pattern::YearApart => {
                let thousands = rest.number(None, of)?;
                rest.0 = rest.0.strip_prefix(',').ok_or(INVALID)?;
                self.year = Some(thousands * 1_000 + rest.number(Some(3), of)?);
                return Ok(());
            }
            Pattern::Fraction(digits) => {
                let before = rest.0.len();
                let part = rest.number(most.or(Some(digits)), of)?;
                let left = 9_usize.checked_sub(before - rest.0.len()).ok_or(INVALID)?;
                let left = u32::try_from(left).map_err(|_| INVALID)?;
                self.nanos = Some(part * 10_i64.pow(left));
                return Ok(());
            }
            Pattern::MonthName => {
                self.month = Some(rest.name(MONTHS.iter().copied(), of)?);
                return Ok(());
            }
            Pattern::MonthShort => {
                self.month = Some(rest.name(short(&MONTHS), of)?);
                return Ok(());
            }
            Pattern::MonthRoman => {
                self.month = Some(rest.name(ROMAN.iter().copied(), of)?);
                return Ok(());
            }
            Pattern::DayName => return rest.name(DAYS.iter().copied(), of).map(drop),
            Pattern::DayShort => return rest.name(short(&DAYS), of).map(drop),
            Pattern::Half | Pattern::HalfDotted => {
                let half = rest.name(["AM", "PM", "A.M.", "P.M."].into_iter(), of)?;
                self.half = Some(if half % 2 == 1 {
                    Half::Morning
                } else {
                    Half::Afternoon
                });
                return Ok(());
            }
            Pattern::Era | Pattern::EraDotted => {
                let era = rest.name(["AD", "BC", "A.D.", "B.C."].into_iter(), of)?;
                self.era = Some(if era % 2 == 1 {
                    Era::After
                } else {
                    Era::Before
                });
                return Ok(());
            }
            Pattern::Century => &mut self.century,
            Pattern::Month => &mut self.month,
            Pattern::Day => &mut self.day,
            Pattern::DayOfYear => &mut self.day_of_year,
            Pattern::IsoWeek => &mut self.iso_week,
            Pattern::IsoDayOfWeek => &mut self.iso_day,
            Pattern::Julian => &mut self.julian,
            Pattern::Hour => &mut self.hour,
            Pattern::HourOfHalf => &mut self.hour_of_half,
            Pattern::Minute => &mut self.minute,
            Pattern::Second => &mut self.second,
            Pattern::SecondOfDay => &mut self.second_of_day,
            Pattern::ZoneHour => &mut self.zone_hour,
            Pattern::ZoneMinute => &mut self.zone_minute,
            // Which quarter or day of the week it is says nothing more.
            Pattern::Quarter | Pattern::DayOfWeek => return rest.number(most, of).map(drop),
            Pattern::WeekOfYear
            | Pattern::WeekOfMonth
            | Pattern::IsoDayOfYear
            | Pattern::Zone
            | Pattern::ZoneOffset => return Err(INVALID),
        };
        *field = Some(rest.number(most, of)?);
        Ok(())
    }

    /// The day that is said. A 0 says nothing.
    fn date(&self) -> Option<i32> {
        let said = |part: Option<i64>| part.filter(|part| *part != 0);
        if let Some(julian) = said(self.julian) {
            return i32::try_from(julian - JULIAN).ok();
        }
        let year = self.iso_year.or(self.year);
        if let Some((year, week)) = self.iso_year.zip(said(self.iso_week)) {
            // The first week is the one that the 4th of January is in.
            let fourth = ymd_to_days(i32::try_from(year).ok()?, 1, 4)?;
            let monday = i64::from(fourth) - i64::from(iso_day_of_week(fourth)) + 1;
            let day = self.iso_day.unwrap_or(1);
            let is_known = (1..=53).contains(&week) && (1..=7).contains(&day);
            return i32::try_from(monday + (week - 1) * 7 + day - 1)
                .ok()
                .filter(|_| is_known);
        }
        let year = match (year, self.century) {
            (Some(year), _) => year,
            (None, Some(century)) => (century - 1) * 100 + 1,
            (None, None) => 0,
        };
        let year = if matches!(self.era, Some(Era::Before)) {
            1 - year
        } else {
            year
        };
        let year = i32::try_from(year).ok().filter(|_| year <= LAST_YEAR)?;
        if let Some(day) = said(self.day_of_year) {
            let [first, next] = [year, year + 1].map(|year| ymd_to_days(year, 1, 1));
            let days = first?..next?;
            let of_year = days.start.checked_add(i32::try_from(day).ok()? - 1);
            return of_year.filter(|day| days.contains(day));
        }
        let month = u32::try_from(said(self.month).unwrap_or(1)).ok()?;
        ymd_to_days(
            year,
            month,
            u32::try_from(said(self.day).unwrap_or(1)).ok()?,
        )
    }

    /// The hour that is said.
    fn hour(&self) -> Option<i64> {
        let Some(hour) = self.hour_of_half else {
            return Some(self.hour.unwrap_or(0));
        };
        let of_half = (1..=12).contains(&hour).then_some(hour % 12)?;
        let is_late = matches!(self.half, Some(Half::Afternoon));
        Some(if is_late { of_half + 12 } else { of_half })
    }

    /// The moment that is said by `text`.
    fn moment(&self, text: &str) -> Result<Moment, ExprEvaluationError> {
        if let Some(hour) = self.hour_of_half.filter(|hour| !(1..=12).contains(hour)) {
            return Err(Unknown::Hour(hour).error());
        }
        let none = || Unknown::Moment(text.to_owned()).error();
        let within = |part: i64, most: i64| (0..most).contains(&part).then_some(part);
        let nanos = || {
            let clock = if let Some(second) = self.second_of_day {
                within(second, 86_400)? * SECOND
            } else {
                let minute = within(self.minute.unwrap_or(0), 60)?;
                let second = within(self.second.unwrap_or(0), 60)?;
                within(self.hour()?, 24)? * HOUR + (minute * 60 + second) * SECOND
            };
            u64::try_from(clock + self.nanos.unwrap_or(0)).ok()
        };
        let (days, nanos) = self.date().zip(nanos()).ok_or_else(none)?;
        let moment = Moment::at((days, nanos)).ok_or_else(none)?;
        let Some(hours) = self.zone_hour else {
            return Ok(moment);
        };
        let minutes = self.zone_minute.unwrap_or(0) * hours.signum();
        let ahead = (-15..=15)
            .contains(&hours)
            .then_some((hours * 60 + minutes) * 60);
        moment.told_ahead(ahead.ok_or_else(none)?).ok_or_else(none)
    }
}
