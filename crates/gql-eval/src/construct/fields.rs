//! The fields of a record that says a date, a time or a duration.

use leaph_gql::Value;
use leaph_gql::spelling::Kind;
use leaph_gql::value::temporal::{days_to_ymd, ymd_to_days};

use super::INVALID;
use super::calendar::{
    day_of_week, first_of_quarter, of_quarter, of_week, of_year, quarter_of, week_of,
};
use super::iso;
use crate::postgres::zone::Zone;
use crate::scalar::ExprEvaluationError;
use crate::temporal::{ratio, too_long};
use crate::wrong::Unknown;

const SECOND: u64 = 1_000_000_000;

/// The parts of a second, and how many nanoseconds each is of.
const PARTS: [(&str, u64); 3] = [
    ("millisecond", 1_000_000),
    ("microsecond", 1_000),
    ("nanosecond", 1),
];

/// The fields of a duration that are months, and how many.
const MONTHS: [(&str, i128); 3] = [("years", 12), ("quarters", 3), ("months", 1)];

/// Those that are so many nanoseconds.
const SPANS: [(&str, i128); 8] = [
    ("weeks", 604_800_000_000_000),
    ("days", 86_400_000_000_000),
    ("hours", 3_600_000_000_000),
    ("minutes", 60_000_000_000),
    ("seconds", 1_000_000_000),
    ("milliseconds", 1_000_000),
    ("microseconds", 1_000),
    ("nanoseconds", 1),
];

/// The nanoseconds of a part of a month: those of the twelfth of a year of 365.2425 days.
const MONTH: i128 = 2_629_746_000_000_000;

/// Those that are still to be read.
pub(super) struct Fields<'a>(Vec<(&'a str, &'a Value)>);

impl<'a> Fields<'a> {
    pub(super) fn of(fields: &'a [(String, Value)]) -> Self {
        let all = fields.iter().map(|(name, value)| (name.as_str(), value));
        Self(all.collect())
    }

    /// What is called `name`, in whichever case.
    pub(super) fn value(&mut self, name: &str) -> Option<&'a Value> {
        let is_it = |(own, _): &(&str, _)| own.eq_ignore_ascii_case(name);
        let at = self.0.iter().position(is_it)?;
        Some(self.0.swap_remove(at).1)
    }

    /// The whole number called `name`.
    fn whole<T: TryFrom<i128>>(&mut self, name: &str) -> Result<Option<T>, ExprEvaluationError> {
        let Some(value) = self.value(name) else {
            return Ok(None);
        };
        let number = value.as_i128().ok_or(INVALID)?;
        let fit = T::try_from(number).map_err(|_| Unknown::Day(number.to_string()).error());
        fit.map(Some)
    }

    /// The `timezone`: an offset, or a name of the IANA database.
    pub(super) fn zone(&mut self) -> Result<Option<Zone>, ExprEvaluationError> {
        let Some(zone) = self.value("timezone") else {
            return Ok(None);
        };
        let Value::Text(name) = zone else {
            return Err(INVALID);
        };
        let zone = iso::offset(name)
            .map(Zone::Fixed)
            .or_else(|| Zone::iana(name));
        zone.ok_or_else(|| Unknown::Zone(name.clone()).error())
            .map(Some)
    }

    /// The day that they say, where they leave something out that of `base`.
    pub(super) fn day(&mut self, base: Option<i32>) -> Result<i32, ExprEvaluationError> {
        let year: Option<i32> = self.whole("year")?;
        let week = [self.whole("week")?, self.whole("dayOfWeek")?];
        let quarter = [self.whole("quarter")?, self.whole("dayOfQuarter")?];
        let told = base.map(days_to_ymd);
        let calendar_year = year.or(told.map(|(year, _, _)| year));
        if week != [None, None] {
            let own = base.and_then(week_of);
            let year = year.or(own.map(|(year, _)| year)).ok_or(INVALID)?;
            let number = week[0].or(own.map(|(_, week)| week)).unwrap_or(1);
            let day = week[1].or(base.map(day_of_week)).unwrap_or(1);
            let none = || Unknown::Day(format!("{year}-W{number:02}-{day}")).error();
            return of_week(year, number, day).ok_or_else(none);
        }
        if let Some(day) = self.whole("ordinalDay")? {
            let year = calendar_year.ok_or(INVALID)?;
            let none = || Unknown::Day(format!("{year}-{day:03}")).error();
            return of_year(year, day).ok_or_else(none);
        }
        if quarter != [None, None] {
            return in_quarter(calendar_year.ok_or(INVALID)?, quarter, told);
        }
        let year = calendar_year.ok_or(INVALID)?;
        let month = self.whole("month")?;
        let month = month.or(told.map(|(_, month, _)| month)).unwrap_or(1);
        let day = self.whole("day")?;
        let day = day.or(told.map(|(_, _, day)| day)).unwrap_or(1);
        calendar(year, month, day)
    }

    /// The nanoseconds since midnight that they say, where they leave something out those of
    /// `base`.
    pub(super) fn clock(&mut self, base: Option<u64>) -> Result<u64, ExprEvaluationError> {
        let base = base.unwrap_or(0);
        let has_part = PARTS.iter().any(|(name, _)| self.has(name));
        let below = if has_part { 0 } else { base % SECOND };
        self.time(base, below)
    }

    /// The same, where a part of a second is counted from the start of that of `base`.
    #[cfg(feature = "cypher")]
    pub(super) fn clock_within(&mut self, base: u64) -> Result<u64, ExprEvaluationError> {
        let mut below = base % SECOND;
        for (name, times) in PARTS {
            if self.has(name) {
                // Its own count is given anew.
                below -= below / times % 1_000 * times;
            }
        }
        self.time(base, below)
    }

    fn has(&self, name: &str) -> bool {
        self.0.iter().any(|(own, _)| own.eq_ignore_ascii_case(name))
    }

    /// The time of day of which `below` nanoseconds of a second are known.
    fn time(&mut self, base: u64, below: u64) -> Result<u64, ExprEvaluationError> {
        let base = base / SECOND;
        let hour: u64 = self.whole("hour")?.unwrap_or(base / 3_600);
        let minute: u64 = self.whole("minute")?.unwrap_or(base / 60 % 60);
        let second: u64 = self.whole("second")?.unwrap_or(base % 60);
        let mut nanos = below;
        for (name, times) in PARTS {
            let part = self.whole::<u64>(name)?.unwrap_or(0).checked_mul(times);
            let sum = part.and_then(|part| nanos.checked_add(part));
            nanos = sum.ok_or(INVALID)?;
        }
        if hour >= 24 || minute >= 60 || second >= 60 || nanos >= SECOND {
            let clock = format!("{hour:02}:{minute:02}:{second:02}.{nanos:09}");
            return Err(Unknown::Clock(clock).error());
        }
        Ok((hour * 3_600 + minute * 60 + second) * SECOND + nanos)
    }

    /// The duration that they say together.
    pub(super) fn lasting(&mut self) -> Result<Value, ExprEvaluationError> {
        let mut lasting = Lasting::default();
        for (name, months) in MONTHS {
            if let Some(count) = self.value(name) {
                lasting.add_months(ratio(count)?, months)?;
            }
        }
        for (name, nanos) in SPANS {
            if let Some(count) = self.value(name) {
                lasting.add_nanos(ratio(count)?, nanos)?;
            }
        }
        lasting.duration()
    }

    /// Refuses a field that one of the kind of `made` has not, or that is there twice.
    pub(super) fn none_left(self, made: &Value) -> Result<(), ExprEvaluationError> {
        self.0.first().map_or(Ok(()), |(name, _)| {
            Err(Unknown::Unit((*name).to_owned(), Kind::of(made)).error())
        })
    }
}

fn calendar(year: i32, month: u32, day: u32) -> Result<i32, ExprEvaluationError> {
    let none = || Unknown::Day(format!("{year}-{month:02}-{day:02}")).error();
    ymd_to_days(year, month, day).ok_or_else(none)
}

/// The day of a quarter and how far into it, of which one is left out: then that of a date that has
/// this year, month and day, if there is one.
fn in_quarter(
    year: i32,
    [quarter, day]: [Option<i32>; 2],
    told: Option<(i32, u32, u32)>,
) -> Result<i32, ExprEvaluationError> {
    let own = told.map(|(_, month, _)| quarter_of(month));
    let quarter = quarter.or(own).unwrap_or(1);
    let none = || Unknown::Day(format!("{year}-Q{quarter}")).error();
    if let Some(day) = day {
        return of_quarter(year, quarter, day).ok_or_else(none);
    }
    let first = first_of_quarter(year, quarter).ok_or_else(none)?;
    let Some((_, month, day)) = told else {
        return Ok(first);
    };
    // The month that is as far into the quarter, and the same day of it.
    let (_, start, _) = days_to_ymd(first);
    calendar(year, start + (month - 1) % 3, day)
}

/// A duration that is being added up.
#[derive(Default)]
pub(super) struct Lasting {
    months: i128,
    nanos: i128,
}

impl Lasting {
    /// Adds `over` by `under` times so many `months`, of which a part of one is its days and less.
    pub(super) fn add_months(
        &mut self,
        (over, under): (i128, i128),
        months: i128,
    ) -> Result<(), ExprEvaluationError> {
        let all = over.checked_mul(months).ok_or_else(too_long)?;
        let whole = all.checked_div(under).ok_or_else(too_long)?;
        let rest = all.checked_rem(under).ok_or_else(too_long)?;
        self.months = self.months.checked_add(whole).ok_or_else(too_long)?;
        self.add_nanos((rest, under), MONTH)
    }

    /// Adds `over` by `under` times so many `nanos`, to the nearest.
    pub(super) fn add_nanos(
        &mut self,
        (over, under): (i128, i128),
        nanos: i128,
    ) -> Result<(), ExprEvaluationError> {
        let sum = || {
            let twice = over
                .checked_mul(nanos)?
                .checked_mul(2)?
                .checked_div(under)?;
            let nearest = twice.checked_add(twice.signum())?.checked_div(2)?;
            self.nanos.checked_add(nearest)
        };
        self.nanos = sum().ok_or_else(too_long)?;
        Ok(())
    }

    pub(super) fn duration(&self) -> Result<Value, ExprEvaluationError> {
        let months = i32::try_from(self.months).map_err(|_| too_long())?;
        let nanos = i64::try_from(self.nanos).map_err(|_| too_long())?;
        Ok(Value::Duration(months, nanos))
    }
}
