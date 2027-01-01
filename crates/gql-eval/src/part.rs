//! What dates, times and durations have as if they were properties: `d.year`, `t.offsetMinutes`,
//! `span.months`.

use leaph_gql::Value;
use leaph_gql::spelling::Kind;
use leaph_gql::value::temporal::{days_to_ymd, ymd_to_days};

use crate::construct::calendar::{day_of_week, first_of_quarter, quarter_of, week_of};
use crate::scalar::ExprEvaluationError;
use crate::temporal::{Clock, Moment, has_zone, is_temporal};
use crate::wrong::Unknown;

const MICROSECOND: i64 = 1_000;
const MILLISECOND: i64 = 1_000 * MICROSECOND;
const SECOND: i64 = 1_000 * MILLISECOND;
const MINUTE: i64 = 60 * SECOND;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;

/// The part of `value` called `name`, if it is a date, a time or a duration.
///
/// A date has `year`, `quarter`, `month`, `week`, `weekYear`, `day`, `ordinalDay`, `weekDay` (also
/// `dayOfWeek`) and `dayOfQuarter`; a time of day `hour`, `minute`, `second`, `millisecond`,
/// `microsecond` and `nanosecond`, the last three each of the whole second; one with a zone
/// `timezone`, `offset`, `offsetMinutes` and `offsetSeconds`; and a moment with a zone
/// `epochSeconds` and `epochMillis` too.
///
/// A duration has its `years`, `quarters` and `months`, each of all its months; its `weeks` and
/// `days`, each of all its time; and its `hours`, `minutes`, `seconds`, `milliseconds`,
/// `microseconds` and `nanoseconds`, each of all its time. One of a day or longer has none of
/// these six, as it keeps no count of days apart from that of hours, and it would have to be a
/// guess whether the days are meant to be among them. What is over of the next longer one is
/// `quartersOfYear`, `monthsOfYear`, `monthsOfQuarter`, `daysOfWeek`, `hoursOfDay`,
/// `minutesOfHour`, `secondsOfMinute`, `millisecondsOfSecond`, `microsecondsOfSecond` and
/// `nanosecondsOfSecond`. Of one that goes back in time, the seconds are those of the whole second
/// before, and the three parts of a second go on from there.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::Unknown`] for a part that there is not.
pub fn part_of(value: &Value, name: &str) -> Option<Result<Value, ExprEvaluationError>> {
    if !is_temporal(value) {
        return None;
    }
    let found = if let Value::Duration(months, nanos) = value {
        let days = nanos / DAY;
        let is_told = days == 0 || !is_of_less_than_a_day(name);
        is_told
            .then(|| of_duration(name, i64::from(*months), *nanos))
            .flatten()
            .map(Value::Int64)
    } else {
        of_when(name, value)
    };
    Some(found.ok_or_else(|| {
        let (name, kind) = (name.to_owned(), Kind::of(value));
        if matches!(value, Value::Duration(..)) && is_of_less_than_a_day(&name) {
            Unknown::Unsupported(name, kind).error()
        } else {
            Unknown::Unit(name, kind).error()
        }
    }))
}

/// Whether a duration of a day or longer does not tell what is called `name`.
fn is_of_less_than_a_day(name: &str) -> bool {
    matches!(
        name,
        "hours" | "minutes" | "seconds" | "milliseconds" | "microseconds" | "nanoseconds"
    )
}

fn of_duration(name: &str, months: i64, nanos: i64) -> Option<i64> {
    Some(match name {
        "years" => months / 12,
        "quarters" => months / 3,
        "months" => months,
        "quartersOfYear" => months % 12 / 3,
        "monthsOfYear" => months % 12,
        "monthsOfQuarter" => months % 3,
        "weeks" => nanos / DAY / 7,
        "days" => nanos / DAY,
        "daysOfWeek" => nanos / DAY % 7,
        "hours" => nanos / HOUR,
        "minutes" => nanos / MINUTE,
        "seconds" => nanos.div_euclid(SECOND),
        "milliseconds" => nanos / MILLISECOND,
        "microseconds" => nanos / MICROSECOND,
        "nanoseconds" => nanos,
        "hoursOfDay" => nanos % DAY / HOUR,
        "minutesOfHour" => nanos % HOUR / MINUTE,
        "secondsOfMinute" => nanos.div_euclid(SECOND) % 60,
        "millisecondsOfSecond" => nanos.rem_euclid(SECOND) / MILLISECOND,
        "microsecondsOfSecond" => nanos.rem_euclid(SECOND) / MICROSECOND,
        "nanosecondsOfSecond" => nanos.rem_euclid(SECOND),
        _ => return None,
    })
}

fn of_when(name: &str, value: &Value) -> Option<Value> {
    let clock = Clock::of(value);
    let has_zone = has_zone(value);
    let moment = Moment::of(value);
    if has_zone {
        let ahead = clock?.offset();
        let whole = match name {
            "timezone" | "offset" => return Some(Value::Text(offset(ahead))),
            "offsetSeconds" => Some(i64::from(ahead)),
            "offsetMinutes" => Some(i64::from(ahead / 60)),
            "epochSeconds" => Some(moment?.utc()?),
            "epochMillis" => {
                let millis = moment?.elapsed()?.div_euclid(i128::from(MILLISECOND));
                Some(i64::try_from(millis).ok()?)
            }
            _ => None,
        };
        if let Some(whole) = whole {
            return Some(Value::Int64(whole));
        }
    }
    let of_clock = clock.and_then(|clock| of_clock(name, i64::try_from(clock.nanos()).ok()?));
    of_clock
        .or_else(|| of_day(name, moment?.shown()?.0))
        .map(Value::Int64)
}

fn of_clock(name: &str, nanos: i64) -> Option<i64> {
    Some(match name {
        "hour" => nanos / HOUR,
        "minute" => nanos % HOUR / MINUTE,
        "second" => nanos % MINUTE / SECOND,
        "millisecond" => nanos % SECOND / MILLISECOND,
        "microsecond" => nanos % SECOND / MICROSECOND,
        "nanosecond" => nanos % SECOND,
        _ => return None,
    })
}

fn of_day(name: &str, days: i32) -> Option<i64> {
    let (year, month, day) = days_to_ymd(days);
    let quarter = quarter_of(month);
    Some(i64::from(match name {
        "year" => year,
        "quarter" => quarter,
        "month" => i32::try_from(month).ok()?,
        "day" => i32::try_from(day).ok()?,
        "week" => week_of(days)?.1,
        "weekYear" => week_of(days)?.0,
        "weekDay" | "dayOfWeek" => day_of_week(days),
        "ordinalDay" => days - ymd_to_days(year, 1, 1)? + 1,
        "dayOfQuarter" => days - first_of_quarter(year, quarter)? + 1,
        _ => return None,
    }))
}

/// How a zone that is `ahead` seconds ahead of UTC is written.
fn offset(ahead: i32) -> String {
    if ahead == 0 {
        return "Z".to_owned();
    }
    let sign = if ahead < 0 { '-' } else { '+' };
    let ahead = ahead.unsigned_abs();
    let (hours, minutes, seconds) = (ahead / 3_600, ahead / 60 % 60, ahead % 60);
    let mut text = format!("{sign}{hours:02}:{minutes:02}");
    if seconds != 0 {
        text = format!("{text}:{seconds:02}");
    }
    text
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::part_of;
    use crate::construct::Constructor;
    use crate::wrong::said;

    fn made(by: Constructor, text: &str) -> Value {
        let made = by.make(Value::Text(text.to_owned()));
        made.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn number(value: &Value, name: &str) -> i64 {
        match part_of(value, name) {
            Some(Ok(Value::Int64(number))) => number,
            found => panic!("{name}: {found:?}"),
        }
    }

    #[test]
    fn a_date_and_a_time_tell_their_parts() {
        let day = made(Constructor::Date, "1984-01-01");
        for (name, wanted) in [
            ("year", 1984),
            ("quarter", 1),
            ("month", 1),
            ("day", 1),
            ("week", 52),
            ("weekYear", 1983),
            ("weekDay", 7),
            ("dayOfWeek", 7),
            ("ordinalDay", 1),
            ("dayOfQuarter", 1),
        ] {
            assert_eq!(number(&day, name), wanted, "{name}");
        }
        let moment = made(
            Constructor::ZonedDatetime,
            "1984-11-11T12:31:14.645876123+01:30",
        );
        for (name, wanted) in [
            ("quarter", 4),
            ("day", 11),
            ("week", 45),
            ("ordinalDay", 316),
            ("dayOfQuarter", 42),
            ("hour", 12),
            ("minute", 31),
            ("second", 14),
            ("millisecond", 645),
            ("microsecond", 645_876),
            ("nanosecond", 645_876_123),
            ("offsetMinutes", 90),
            ("offsetSeconds", 5400),
            ("epochSeconds", 469_018_874),
            ("epochMillis", 469_018_874_645),
        ] {
            assert_eq!(number(&moment, name), wanted, "{name}");
        }
        for (text, wanted) in [
            ("01:00+01:30", "+01:30"),
            ("01:00-02:05:09", "-02:05:09"),
            ("01:00Z", "Z"),
        ] {
            let time = made(Constructor::ZonedTime, text);
            let wanted = Some(Ok(Value::Text(wanted.to_owned())));
            assert_eq!(part_of(&time, "offset"), wanted);
            assert_eq!(part_of(&time, "timezone"), wanted);
        }
    }

    #[test]
    fn a_duration_tells_hours_only_below_a_day() {
        const SECOND: i64 = 1_000_000_000;
        let short = Value::Duration(16, 3_661 * SECOND + 111_222_333);
        for (name, wanted) in [
            ("years", 1),
            ("quarters", 5),
            ("months", 16),
            ("quartersOfYear", 1),
            ("monthsOfYear", 4),
            ("monthsOfQuarter", 1),
            ("weeks", 0),
            ("days", 0),
            ("hours", 1),
            ("minutes", 61),
            ("seconds", 3_661),
            ("milliseconds", 3_661_111),
            ("microseconds", 3_661_111_222),
            ("nanoseconds", 3_661_111_222_333),
            ("millisecondsOfSecond", 111),
            ("microsecondsOfSecond", 111_222),
            ("nanosecondsOfSecond", 111_222_333),
        ] {
            assert_eq!(number(&short, name), wanted, "{name}");
        }
        let long = Value::Duration(0, -(10 * 86_400 + 2 * 3_600 + 3 * 60 + 4) * SECOND);
        for (name, wanted) in [
            ("weeks", -1),
            ("days", -10),
            ("daysOfWeek", -3),
            ("hoursOfDay", -2),
            ("minutesOfHour", -3),
            ("secondsOfMinute", -4),
        ] {
            assert_eq!(number(&long, name), wanted, "{name}");
        }
        let back = Value::Duration(0, -1_250_000_000);
        for (name, wanted) in [
            ("seconds", -2),
            ("secondsOfMinute", -2),
            ("millisecondsOfSecond", 750),
            ("microsecondsOfSecond", 750_000),
            ("nanosecondsOfSecond", 750_000_000),
        ] {
            assert_eq!(number(&back, name), wanted, "{name}");
        }
        let refused = part_of(&long, "hours").expect("a duration");
        assert_eq!(
            said(refused),
            "unit \"hours\" not supported for type interval"
        );
    }

    #[test]
    fn what_it_has_not_is_refused() {
        let day = made(Constructor::Date, "1984-01-01");
        let time = made(Constructor::LocalTime, "01:02:03");
        for (value, name) in [
            (&day, "hour"),
            (&day, "offset"),
            (&time, "year"),
            (&time, "timezone"),
            (&time, "epochSeconds"),
            (&Value::Duration(0, 0), "year"),
        ] {
            let found = part_of(value, name).expect("a date or a time");
            assert!(said(found).contains("not recognized"), "{name}");
        }
        assert_eq!(part_of(&Value::Int64(1), "year"), None);
    }
}
