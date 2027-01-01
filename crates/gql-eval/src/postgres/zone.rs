//! `AT TIME ZONE`: what clocks elsewhere show, and when they show it.
//!
//! The rules of the zones are those that this crate was built with, and never those of the
//! machine: hosts that work out the same have to come to the same.

mod abbreviations;

use std::sync::OnceLock;

use jiff::Timestamp;
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};
use leaph_gql::postgres::TimeField;
use leaph_gql::{Value, spelling};

use super::{INVALID, when};
use crate::scalar::ExprEvaluationError;
use crate::temporal::{Clock, Moment};
use crate::wrong::Unknown;

const OVERFLOW: ExprEvaluationError = ExprEvaluationError::NumericOverflow;

const SECOND: i64 = 1_000_000_000;
const DAY: i64 = 86_400;

/// The seconds after which the calendar is the same again.
const CYCLE: i64 = 146_097 * DAY;
/// Seconds since 1970, in the years 9000 and -7500, between which rules are looked up.
const LATEST: i64 = 221_845_392_000;
const EARLIEST: i64 = -300_000_000_000;
/// Seconds since 1970, in 2040: a zone whose clocks are still changed then is one where they are
/// changed each year.
const SETTLED: i64 = 2_208_988_800;

/// The zones of the IANA database.
static KNOWN: OnceLock<TimeZoneDatabase> = OnceLock::new();

/// How clocks are set somewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Zone {
    /// So many seconds ahead of UTC at all times.
    Fixed(i64),
    /// By rules.
    Ruled(TimeZone),
    /// By rules, but as when they say that it has this abbreviation, last or next.
    Called(TimeZone, &'static str),
}

impl Zone {
    /// The one that `zone` names, or that is ahead by it.
    pub(super) fn of(zone: &Value) -> Result<Self, ExprEvaluationError> {
        match zone {
            Value::Text(name) => {
                Self::named(name).ok_or_else(|| Unknown::Zone(name.clone()).error())
            }
            Value::Duration(0, nanos) if nanos / SECOND / DAY == 0 => {
                Ok(Self::Fixed(nanos / SECOND))
            }
            _ => Err(INVALID),
        }
    }

    /// The one called `name`: an abbreviation, a name of the IANA database, or a rule as POSIX
    /// writes it, whose offset is behind UTC.
    pub(super) fn named(name: &str) -> Option<Self> {
        let is_name = |(known, _): &&(&str, i32)| known.eq_ignore_ascii_case(name);
        if let Some((_, ahead)) = abbreviations::FIXED.iter().find(is_name) {
            return Some(Self::Fixed(i64::from(*ahead)));
        }
        let known = KNOWN.get_or_init(TimeZoneDatabase::bundled);
        let mut called = abbreviations::NAMED.iter();
        if let Some((called, zone)) = called.find(|(known, _)| known.eq_ignore_ascii_case(name)) {
            let rules = known.get(zone).ok()?;
            return Some(Self::Called(rules, called));
        }
        Self::ruled(name)
    }

    /// The one that `name` is in the IANA database.
    pub(crate) fn iana(name: &str) -> Option<Self> {
        let known = KNOWN.get_or_init(TimeZoneDatabase::bundled);
        known.get(name).ok().map(Self::Ruled)
    }

    /// The one that `name` is in the IANA database, or the rule that it is.
    pub(super) fn ruled(name: &str) -> Option<Self> {
        Self::iana(name).or_else(|| {
            let is_bare =
                name.starts_with(|first: char| first.is_ascii_digit() || "+-".contains(first));
            // PostgreSQL does not ask for the abbreviation that it starts with.
            let rule = if is_bare {
                format!("<UTC>{name}")
            } else if let Some((called, rest)) = name.split_once('>') {
                // PostgreSQL calls a zone by its minutes too, which POSIX has no word for.
                format!("{}>{rest}", called.replace(':', ""))
            } else {
                name.to_owned()
            };
            TimeZone::posix(&rule).ok().map(Self::Ruled)
        })
    }

    /// Its name in the IANA database, if it is there.
    pub(super) fn iana_name(&self) -> Option<&str> {
        match self {
            Self::Ruled(rules) => rules.iana_name(),
            Self::Fixed(_) | Self::Called(..) => None,
        }
    }

    /// Whether its clocks have always been those of UTC.
    pub(super) fn is_utc(&self) -> bool {
        match self {
            Self::Fixed(ahead) => *ahead == 0,
            Self::Ruled(rules) => {
                let is_changed = rules.following(Timestamp::MIN).next().is_some();
                !is_changed && rules.to_offset(Timestamp::MIN) == Offset::UTC
            }
            Self::Called(..) => false,
        }
    }

    /// The seconds that its clocks are ahead at `utc`.
    pub(crate) fn at(&self, utc: i64) -> Option<i64> {
        Some(match self {
            Self::Fixed(ahead) => *ahead,
            Self::Ruled(rules) => i64::from(rules.to_offset(looked_up(utc)?).seconds()),
            Self::Called(rules, name) => i64::from(called(rules, name, looked_up(utc)?).seconds()),
        })
    }

    /// The seconds that its clocks are ahead when they show `local`. An hour that is left out
    /// counts on from before it, and one that there are two of is the second.
    pub(crate) fn showing(&self, local: i64) -> Option<i64> {
        let rules = match self {
            Self::Fixed(ahead) => return Some(*ahead),
            Self::Ruled(rules) | Self::Called(rules, _) => rules,
        };
        let shown = Offset::UTC.to_datetime(looked_up(local)?);
        let ahead = match rules.to_ambiguous_timestamp(shown).offset() {
            AmbiguousOffset::Unambiguous { offset } => offset,
            AmbiguousOffset::Gap { before, .. } => before,
            AmbiguousOffset::Fold { after, .. } => after,
        };
        let ahead = i64::from(ahead.seconds());
        match self {
            Self::Called(..) => self.at(local.checked_sub(ahead)?),
            Self::Fixed(_) | Self::Ruled(_) => Some(ahead),
        }
    }

    /// The seconds that its clocks are ahead on any day from now on, if no rule changes them.
    pub(crate) fn always(&self) -> Option<i64> {
        let rules = match self {
            Self::Fixed(ahead) => return Some(*ahead),
            Self::Ruled(rules) | Self::Called(rules, _) => rules,
        };
        let settled = Timestamp::from_second(SETTLED).ok()?;
        let changes = rules.following(settled).next().is_some();
        (!changes).then(|| i64::from(rules.to_offset(settled).seconds()))
    }
}

/// How far ahead a zone of `rules` is when it is called `name`: at `when` or, if it is not then,
/// the last time before or the first after. One that never is has the time that it has.
fn called(rules: &TimeZone, name: &str, when: Timestamp) -> Offset {
    let now = rules.to_offset_info(when);
    if now.abbreviation() == name || !abbreviations::LASTING.contains(&name) {
        return now.offset();
    }
    let mut before = rules.preceding(when);
    let before = before.find(|change| change.abbreviation() == name);
    let mut after = rules.following(when);
    let found = before.or_else(|| after.find(|change| change.abbreviation() == name));
    found.map_or_else(|| now.offset(), |change| change.offset())
}

/// When the rules are looked up for `seconds`: then, or in a year that has the same calendar.
/// Before all of them there is nothing that changes.
fn looked_up(seconds: i64) -> Option<Timestamp> {
    let beyond = seconds.saturating_sub(LATEST).max(0);
    let cycles = beyond / CYCLE + i64::from(beyond % CYCLE != 0);
    let seconds = seconds.checked_sub(cycles.checked_mul(CYCLE)?)?;
    Timestamp::from_second(seconds.max(EARLIEST)).ok()
}

impl Zone {
    /// What its clocks show `when` there is a moment with a zone, and that moment when they show
    /// one without. A date is the moment that it began in UTC.
    pub(super) fn converted(&self, when: &Value) -> Result<Value, ExprEvaluationError> {
        if let Value::Time(_) | Value::LocalTime(_) | Value::ZonedTime(..) = when {
            // Where clocks are changed each year, the day that it is asked on would tell.
            let ahead = self.always().ok_or(INVALID)?;
            let ahead = i32::try_from(ahead).map_err(|_| OVERFLOW)?;
            let clock = Clock::of(when).and_then(|clock| clock.told(ahead));
            return clock.map(Clock::zoned).ok_or(OVERFLOW);
        }
        let moment = Moment::of(when).ok_or(INVALID)?;
        let found = if matches!(when, Value::LocalDateTime(..)) {
            let ahead = moment.utc().and_then(|local| self.showing(local));
            ahead.and_then(|ahead| moment.told_ahead(ahead)?.zoned())
        } else {
            let ahead = moment.utc().and_then(|utc| self.at(utc));
            let shown = ahead.and_then(|ahead| moment.told_ahead(ahead.checked_neg()?));
            shown.map(Moment::local)
        };
        found.ok_or(OVERFLOW)
    }

    /// When the `field` that `when` is in began here.
    pub(super) fn beginning(
        &self,
        field: TimeField,
        when: &Value,
    ) -> Result<Value, ExprEvaluationError> {
        // One without a zone is on a clock of UTC.
        let moment = Moment::of(when).ok_or(INVALID)?;
        let when = moment.zoned().ok_or(OVERFLOW)?;
        let began = when::beginning(field, &self.converted(&when)?)?;
        if !when::is_below_day(field) {
            return self.converted(&began);
        }
        // An hour that there are two of began when its own clock showed it.
        let ahead = moment.utc().and_then(|utc| self.at(utc));
        let began = Moment::of(&began).ok_or(INVALID)?;
        let began = ahead.and_then(|ahead| began.told_ahead(ahead)?.zoned());
        began.ok_or(OVERFLOW)
    }

    /// What it is called `when` there is that moment.
    pub(super) fn abbreviation(&self, when: &Value) -> Option<String> {
        let utc = Moment::of(when)?.utc()?;
        match self {
            Self::Fixed(0) => Some("UTC".to_owned()),
            Self::Fixed(ahead) => {
                let ahead = i32::try_from(*ahead).ok()?;
                Some(spelling::write_offset(ahead))
            }
            Self::Called(_, name) => Some((*name).to_owned()),
            Self::Ruled(rules) => {
                let now = rules.to_offset_info(looked_up(utc)?);
                Some(now.abbreviation().to_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::ast::{Keyword, ValueType};
    use leaph_gql::postgres::PostgresFunction;

    use super::*;
    use crate::cast::eval_cast_expr;
    use crate::postgres::eval_postgres_function;

    fn converted(zone: &Value, when: &Value) -> Result<Value, ExprEvaluationError> {
        Zone::of(zone)?.converted(when)
    }

    /// Zones that are no names of the database, what clocks show, what those in the zone show when
    /// ones in UTC do, and what those do when these in the zone do, by `PostgreSQL` 16.
    const RULES: &[[&str; 4]] = &[
        [
            "UTC",
            "2024-07-01 12:00:00.25",
            "2024-07-01 12:00:00.25",
            "2024-07-01 12:00:00.25+00",
        ],
        [
            "JST",
            "2024-07-01 12:00:00.25",
            "2024-07-01 21:00:00.25",
            "2024-07-01 03:00:00.25+00",
        ],
        [
            "PDT",
            "2024-07-01 12:00:00.25",
            "2024-07-01 05:00:00.25",
            "2024-07-01 19:00:00.25+00",
        ],
        [
            "Z",
            "2024-07-01 12:00:00.25",
            "2024-07-01 12:00:00.25",
            "2024-07-01 12:00:00.25+00",
        ],
        [
            "+09",
            "2024-07-01 12:00:00.25",
            "2024-07-01 03:00:00.25",
            "2024-07-01 21:00:00.25+00",
        ],
        [
            "-3:30",
            "2024-07-01 12:00:00.25",
            "2024-07-01 15:30:00.25",
            "2024-07-01 08:30:00.25+00",
        ],
        [
            "UTC+3",
            "2024-07-01 12:00:00.25",
            "2024-07-01 09:00:00.25",
            "2024-07-01 15:00:00.25+00",
        ],
        [
            "<+03>-3",
            "2024-07-01 12:00:00.25",
            "2024-07-01 15:00:00.25",
            "2024-07-01 09:00:00.25+00",
        ],
        [
            "EST5EDT,M3.2.0,M11.1.0",
            "2024-03-10 02:30",
            "2024-03-09 21:30:00",
            "2024-03-10 07:30:00+00",
        ],
        [
            "EST5EDT,M3.2.0,M11.1.0",
            "2024-07-01 12:00:00.25",
            "2024-07-01 08:00:00.25",
            "2024-07-01 16:00:00.25+00",
        ],
    ];

    /// The same of names of the database.
    #[cfg(feature = "zones")]
    const NAMES: &[[&str; 4]] = &[
        [
            "Asia/Tokyo",
            "2024-07-01 12:00:00.25",
            "2024-07-01 21:00:00.25",
            "2024-07-01 03:00:00.25+00",
        ],
        [
            "Asia/Tokyo",
            "1883-11-18 12:02",
            "1883-11-18 21:20:59",
            "1883-11-18 02:43:01+00",
        ],
        [
            "Asia/Tokyo",
            "0044-03-15 06:00 BC",
            "0044-03-15 15:18:59 BC",
            "0044-03-14 20:41:01+00 BC",
        ],
        [
            "Asia/Tokyo",
            "9999-12-31 23:00",
            "10000-01-01 08:00:00",
            "9999-12-31 14:00:00+00",
        ],
        [
            "America/New_York",
            "2024-03-10 02:30",
            "2024-03-09 21:30:00",
            "2024-03-10 07:30:00+00",
        ],
        [
            "America/New_York",
            "2024-11-03 01:30",
            "2024-11-02 21:30:00",
            "2024-11-03 06:30:00+00",
        ],
        [
            "America/New_York",
            "2500-07-01 06:00",
            "2500-07-01 02:00:00",
            "2500-07-01 10:00:00+00",
        ],
        [
            "europe/london",
            "2024-03-31 01:15",
            "2024-03-31 02:15:00",
            "2024-03-31 01:15:00+00",
        ],
        [
            "europe/london",
            "2024-10-27 01:15",
            "2024-10-27 01:15:00",
            "2024-10-27 01:15:00+00",
        ],
        [
            "Australia/Lord_Howe",
            "2024-04-07 01:45",
            "2024-04-07 12:15:00",
            "2024-04-06 15:15:00+00",
        ],
        [
            "Australia/Lord_Howe",
            "2024-10-06 02:15",
            "2024-10-06 13:15:00",
            "2024-10-05 15:45:00+00",
        ],
        [
            "Pacific/Apia",
            "2011-12-30 12:00",
            "2011-12-31 02:00:00",
            "2011-12-30 22:00:00+00",
        ],
        [
            "MSK",
            "2024-07-01 12:00:00.25",
            "2024-07-01 15:00:00.25",
            "2024-07-01 09:00:00.25+00",
        ],
        [
            "MSK",
            "2005-07-01 00:00",
            "2005-07-01 03:00:00",
            "2005-06-30 21:00:00+00",
        ],
        [
            "MSK",
            "2012-07-01 00:00",
            "2012-07-01 04:00:00",
            "2012-06-30 20:00:00+00",
        ],
        [
            "MSK",
            "1900-06-01 00:00",
            "1900-06-01 03:00:00",
            "1900-05-31 21:00:00+00",
        ],
        [
            "Etc/GMT-14",
            "2024-07-01 12:00:00.25",
            "2024-07-02 02:00:00.25",
            "2024-06-30 22:00:00.25+00",
        ],
    ];

    fn read(spelt: &str) -> (Value, Value) {
        let zoned = ValueType::ZonedDateTime {
            keyword: Keyword::new("TIMESTAMP WITH TIME ZONE"),
            precision: None,
        };
        let local = ValueType::LocalDateTime {
            keyword: Keyword::new("TIMESTAMP"),
            precision: None,
        };
        let read = |declared| eval_cast_expr(text(spelt), &declared).expect("a moment");
        (read(zoned), read(local))
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn agrees(answers: &[[&str; 4]]) {
        for [zone, shown, there, utc] in answers {
            let (moment, local) = read(shown);
            for (when, wanted) in [(moment, there), (local, utc)] {
                let found = eval_postgres_function(PostgresFunction::InZone, &[text(zone), when]);
                let found = found.map(|found| spelling::write(&found));
                assert_eq!(found, Ok(Some((*wanted).to_owned())), "{zone} {shown}");
            }
        }
    }

    #[test]
    fn clocks_elsewhere_show_what_postgresql_says() {
        agrees(RULES);
        #[cfg(feature = "zones")]
        agrees(NAMES);
    }

    #[test]
    #[cfg(feature = "zones")]
    fn the_calendar_goes_on_after_the_rules() {
        let cycles = CYCLE * 700;
        for shown in ["2024-07-01 12:00", "2024-12-31 23:59", "2024-11-03 01:30"] {
            let zone = text("America/New_York");
            let (_, near) = read(shown);
            let Value::LocalDateTime(seconds, _) = near else {
                panic!("{near:?}")
            };
            let far = Value::LocalDateTime(seconds + cycles, 0);
            let moved = |found| match found {
                Ok(Value::ZonedDateTime(seconds, ..) | Value::LocalDateTime(seconds, _)) => seconds,
                other => panic!("{other:?}"),
            };
            let found = converted(&zone, &far);
            assert_eq!(moved(found) - cycles, moved(converted(&zone, &near)));
            let (near, far) = (
                Value::DateTime(seconds, 0),
                Value::DateTime(seconds + cycles, 0),
            );
            let found = converted(&zone, &far);
            assert_eq!(moved(found) - cycles, moved(converted(&zone, &near)));
        }
    }

    #[test]
    fn a_zone_may_be_an_interval() {
        let (moment, _) = read("2024-07-01 12:00");
        let hours = |hours: i64| Value::Duration(0, hours * 3_600 * SECOND);
        let there = converted(&hours(-20), &moment);
        assert_eq!(there, Ok(read("2024-06-30 16:00").1));
        for zone in [
            hours(24),
            hours(-24),
            Value::Duration(1, 0),
            Value::Int64(9),
        ] {
            assert_eq!(converted(&zone, &moment), Err(INVALID), "{zone:?}");
        }
    }

    #[test]
    fn a_time_of_day_is_shown_elsewhere_too() {
        let hour = |hour: u64| hour * 3_600 * 1_000_000_000;
        for (when, shown) in [
            (Value::Time(hour(12)), 21),
            (Value::LocalTime(hour(20)), 5),
            (Value::ZonedTime(hour(1), 2 * 3_600), 8),
        ] {
            let there = converted(&text("JST"), &when);
            assert_eq!(
                there,
                Ok(Value::ZonedTime(hour(shown), 9 * 3_600)),
                "{when:?}"
            );
        }
        for (zone, shown, ahead) in [("+09", 3, -9), ("<XYZ>-9", 21, 9), ("UTC", 12, 0)] {
            let there = converted(&text(zone), &Value::LocalTime(hour(12)));
            assert_eq!(
                there,
                Ok(Value::ZonedTime(hour(shown), ahead * 3_600)),
                "{zone}"
            );
        }
        #[cfg(feature = "zones")]
        for zone in ["Asia/Tokyo", "MSK"] {
            let there = converted(&text(zone), &Value::LocalTime(hour(12)));
            let ahead = if zone == "MSK" { 3 } else { 9 };
            let shown = Value::ZonedTime(hour(12 + ahead), i32::try_from(ahead).unwrap() * 3_600);
            assert_eq!(there, Ok(shown), "{zone}");
        }
        let rule = text("EST5EDT,M3.2.0,M11.1.0");
        assert_eq!(converted(&rule, &Value::Time(0)), Err(INVALID));
    }

    #[test]
    fn a_zone_that_nobody_knows_is_told_of() {
        let (moment, _) = read("2024-07-01 12:00");
        for zone in ["nowhere", "", "+", "Asia/Nowhere"] {
            let there = converted(&text(zone), &moment);
            let whole = format!("time zone \"{zone}\" not recognized");
            assert_eq!(there.map_err(|why| why.to_string()), Err(whole));
        }
        assert_eq!(converted(&text("JST"), &Value::Int64(1)), Err(INVALID));
    }

    #[test]
    fn a_field_begins_when_clocks_in_the_zone_show_it() {
        let eastern = "EST5EDT,M3.2.0,M11.1.0";
        for (field, zone, when, began) in [
            (
                "hour",
                eastern,
                "2024-11-03 06:30",
                "2024-11-03 06:00:00+00",
            ),
            (
                "hour",
                eastern,
                "2024-11-03 05:30",
                "2024-11-03 05:00:00+00",
            ),
            ("day", eastern, "2024-11-03 06:30", "2024-11-03 04:00:00+00"),
            (
                "week",
                eastern,
                "2024-11-05 05:30",
                "2024-11-04 05:00:00+00",
            ),
            ("hour", "IST", "2024-07-01 05:20", "2024-07-01 05:00:00+00"),
            ("day", "JST", "2024-07-01 00:00", "2024-06-30 15:00:00+00"),
        ] {
            let (moment, local) = read(when);
            for when in [moment, local] {
                let given = [text(field), when, text(zone)];
                let found = eval_postgres_function(PostgresFunction::BeginningOf, &given);
                let found = found.map(|found| spelling::write(&found));
                assert_eq!(found, Ok(Some(began.to_owned())), "{field} {zone}");
            }
        }
    }
}
