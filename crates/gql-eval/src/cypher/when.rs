//! Cypher's functions of dates and times: when something began, and how long it is between two.

use leaph_gql::Value;
use leaph_gql::ast::CypherFunction;
use leaph_gql::spelling::Kind;
use leaph_gql::value::temporal::{days_to_ymd, ymd_to_days};

use super::{INVALID, integer};
use crate::construct::Constructor;
use crate::construct::calendar::{day_of_week, of_week, week_of};
use crate::scalar::ExprEvaluationError;
use crate::temporal::{Clock, Moment, has_zone, too_long};
use crate::wrong::Unknown;

const DAY: i64 = 86_400_000_000_000;

/// What `truncate` counts in.
#[derive(Clone, Copy)]
enum Unit {
    Months(i32),
    WeekYear,
    Week,
    Nanos(u64),
}

/// Every one, by its name.
const UNITS: [(&str, Unit); 14] = [
    ("millennium", Unit::Months(12_000)),
    ("century", Unit::Months(1_200)),
    ("decade", Unit::Months(120)),
    ("year", Unit::Months(12)),
    ("weekYear", Unit::WeekYear),
    ("quarter", Unit::Months(3)),
    ("month", Unit::Months(1)),
    ("week", Unit::Week),
    ("day", Unit::Nanos(86_400_000_000_000)),
    ("hour", Unit::Nanos(3_600_000_000_000)),
    ("minute", Unit::Nanos(60_000_000_000)),
    ("second", Unit::Nanos(1_000_000_000)),
    ("millisecond", Unit::Nanos(1_000_000)),
    ("microsecond", Unit::Nanos(1_000)),
];

/// What `function` makes of `args`, none of which is `NULL`, if it is one of these.
pub(super) fn made(
    function: CypherFunction,
    args: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let by = match function {
        CypherFunction::TruncateDate => Constructor::Date,
        CypherFunction::TruncateDatetime => Constructor::ZonedDatetime,
        CypherFunction::TruncateLocalDatetime => Constructor::LocalDatetime,
        CypherFunction::TruncateTime => Constructor::ZonedTime,
        CypherFunction::TruncateLocalTime => Constructor::LocalTime,
        function => return counted(function, args),
    };
    Some(match args {
        [Value::Text(unit), when] => truncated(by, unit, when, &[]),
        [Value::Text(unit), when, Value::Record(fields)] => truncated(by, unit, when, fields),
        _ => Err(INVALID),
    })
}

/// The same of those that are counted from 1970 or from another moment.
fn counted(function: CypherFunction, args: &[Value]) -> Option<Result<Value, ExprEvaluationError>> {
    let made = match (function, args) {
        (CypherFunction::FromEpoch, [seconds, nanos]) => integer(seconds)
            .and_then(|seconds| Ok((seconds, integer(nanos)?)))
            .and_then(|(seconds, nanos)| since_1970(seconds, nanos)),
        (CypherFunction::FromEpochMillis, [millis]) => integer(millis).and_then(|millis| {
            since_1970(
                millis.div_euclid(1_000),
                millis.rem_euclid(1_000) * 1_000_000,
            )
        }),
        (
            CypherFunction::Between
            | CypherFunction::InMonths
            | CypherFunction::InDays
            | CypherFunction::InSeconds,
            [from, to],
        ) => between(function, from, to),
        _ => return None,
    };
    Some(made)
}

fn since_1970(seconds: i64, nanos: i64) -> Result<Value, ExprEvaluationError> {
    let whole = seconds.checked_add(nanos.div_euclid(1_000_000_000));
    let nanos = u32::try_from(nanos.rem_euclid(1_000_000_000)).ok();
    let moment = whole.zip(nanos);
    moment
        .map(|(seconds, nanos)| Value::ZonedDateTime(seconds, nanos, 0))
        .ok_or(INVALID)
}

/// When the `unit` that `when` is in began where its clock is, but for what `fields` say.
fn truncated(
    by: Constructor,
    unit: &str,
    when: &Value,
    fields: &[(String, Value)],
) -> Result<Value, ExprEvaluationError> {
    let kind = || Kind::of(when);
    let (_, length) = UNITS
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case(unit))
        .ok_or_else(|| Unknown::Unit(unit.to_owned(), kind()).error())?;
    let has_zone = has_zone(when);
    let (days, nanos, ahead) = if let Some(moment) = Moment::of(when) {
        let (days, nanos) = moment.shown().ok_or(INVALID)?;
        (Some(days), nanos, moment.offset())
    } else {
        let clock = Clock::of(when).ok_or(INVALID)?;
        (None, clock.nanos(), clock.offset())
    };
    let began = match (*length, days) {
        (Unit::Nanos(length), days) => Some((days, nanos - nanos % length)),
        (length, Some(days)) => first_day(length, days).map(|day| (Some(day), 0)),
        (_, None) => return Err(Unknown::Unsupported(unit.to_owned(), kind()).error()),
    };
    // There is no part of a day in a date.
    let is_too_short = matches!(length, Unit::Nanos(length) if *length < 86_400_000_000_000);
    if is_too_short && (by == Constructor::Date || matches!(when, Value::Date(_))) {
        return Err(Unknown::Unsupported(unit.to_owned(), kind()).error());
    }
    by.begun_at(began.ok_or(INVALID)?, has_zone.then_some(ahead), fields)
}

/// The first day of the unit of `length` that the day `days` is in.
fn first_day(length: Unit, days: i32) -> Option<i32> {
    match length {
        Unit::Nanos(_) => Some(days),
        Unit::Week => days.checked_sub(day_of_week(days))?.checked_add(1),
        Unit::WeekYear => of_week(week_of(days)?.0, 1, 1),
        Unit::Months(length) => {
            let (year, month, _) = days_to_ymd(days);
            let month = i32::try_from(month).ok()?.checked_sub(1)?;
            let count = year.checked_mul(12)?.checked_add(month)?;
            let first = count.checked_sub(count.rem_euclid(length))?;
            let month = u32::try_from(first.rem_euclid(12)).ok()?.checked_add(1)?;
            ymd_to_days(first.div_euclid(12), month, 1)
        }
    }
}

/// How long it is from `from` to `to`, less than nothing if `to` comes first. Where one of them has
/// no date, both are on the same day, and where one has no zone, both are in the same.
fn between(
    function: CypherFunction,
    from: &Value,
    to: &Value,
) -> Result<Value, ExprEvaluationError> {
    let (start, end) = (End::of(from)?, End::of(to)?);
    let is_dated = start.days.is_some() && end.days.is_some();
    let is_zoned = start.ahead.is_some() && end.ahead.is_some();
    let moment = |end: &End| {
        let days = end.days.filter(|_| is_dated).unwrap_or(0);
        let moment = Moment::at((days, end.nanos))?;
        Some(moment.on(end.ahead.filter(|_| is_zoned).unwrap_or(0)))
    };
    let found = || {
        let (start, end) = (moment(&start)?, moment(&end)?);
        let elapsed = |start: Moment| end.elapsed()?.checked_sub(start.elapsed()?);
        Some(match function {
            CypherFunction::InSeconds => (0, elapsed(start)?),
            CypherFunction::InDays => {
                let day = i128::from(DAY);
                let days = if is_dated { elapsed(start)? / day } else { 0 };
                (0, days * day)
            }
            CypherFunction::InMonths => (whole_months(start, end)?, 0),
            _ => {
                let months = whole_months(start, end)?;
                (months, elapsed(start.after((months, 0))?)?)
            }
        })
    };
    let (months, nanos) = found().ok_or_else(too_long)?;
    let nanos = i64::try_from(nanos).map_err(|_| too_long())?;
    Ok(Value::Duration(months, nanos))
}

/// The most months that lead from `start` toward `end`, but not past it.
fn whole_months(start: Moment, end: Moment) -> Option<i32> {
    // Where the clock of the one shows the other.
    let end = end.moved_to(start.offset())?;
    let month_and_rest = |moment: Moment| {
        let (days, nanos) = moment.shown()?;
        let (year, month, day) = days_to_ymd(days);
        let months = year
            .checked_mul(12)?
            .checked_add(i32::try_from(month).ok()?)?;
        Some((months, (day, nanos)))
    };
    let ((first, early), (last, late)) = (month_and_rest(start)?, month_and_rest(end)?);
    let months = last.checked_sub(first)?;
    Some(match months {
        1.. if late < early => months - 1,
        ..=-1 if late > early => months + 1,
        months => months,
    })
}

/// One of the two that it is between.
struct End {
    days: Option<i32>,
    nanos: u64,
    ahead: Option<i32>,
}

impl End {
    fn of(value: &Value) -> Result<Self, ExprEvaluationError> {
        let has_zone = has_zone(value);
        if let Some(moment) = Moment::of(value) {
            let (days, nanos) = moment.shown().ok_or_else(too_long)?;
            return Ok(Self {
                days: Some(days),
                nanos,
                ahead: has_zone.then(|| moment.offset()),
            });
        }
        let clock = Clock::of(value).ok_or(INVALID)?;
        Ok(Self {
            days: None,
            nanos: clock.nanos(),
            ahead: has_zone.then(|| clock.offset()),
        })
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CypherFunction as F;

    use super::super::eval_cypher_function;
    use crate::construct::Constructor as C;

    fn made(by: C, text: &str) -> Value {
        let made = by.make(Value::Text(text.to_owned()));
        made.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    fn told(function: F, args: &[Value]) -> Result<String, String> {
        let found = eval_cypher_function(function, args);
        found
            .map(|made| made.to_string())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn it_is_told_when_something_began() {
        let moment = made(C::ZonedDatetime, "1984-11-11T12:31:14.645876123-01:00");
        let local = made(C::LocalDatetime, "1984-01-01T12:31:14.645876123");
        let day = made(C::Date, "2017-10-11");
        let clock = made(C::ZonedTime, "12:31:14.645876123-01:00");
        let number = |name: &str, number| vec![(name.to_owned(), Value::Int64(number))];
        for (function, unit, when, fields, wanted) in [
            (F::TruncateDate, "millennium", &day, vec![], "2000-01-01"),
            (F::TruncateDate, "century", &local, vec![], "1900-01-01"),
            (
                F::TruncateDate,
                "decade",
                &moment,
                number("day", 2),
                "1980-01-02",
            ),
            (F::TruncateDate, "year", &moment, vec![], "1984-01-01"),
            (F::TruncateDate, "weekYear", &local, vec![], "1983-01-03"),
            (F::TruncateDate, "quarter", &moment, vec![], "1984-10-01"),
            (F::TruncateDate, "month", &day, vec![], "2017-10-01"),
            (
                F::TruncateDate,
                "week",
                &day,
                number("dayOfWeek", 2),
                "2017-10-10",
            ),
            (F::TruncateDate, "day", &moment, vec![], "1984-11-11"),
            (
                F::TruncateDatetime,
                "month",
                &moment,
                vec![],
                "1984-11-01T00:00:00-01:00",
            ),
            (
                F::TruncateDatetime,
                "hour",
                &moment,
                vec![("timezone".to_owned(), Value::Text("+02:00".to_owned()))],
                "1984-11-11T12:00:00+02:00",
            ),
            (
                F::TruncateDatetime,
                "day",
                &day,
                vec![],
                "2017-10-11T00:00:00Z",
            ),
            (
                F::TruncateLocalDatetime,
                "minute",
                &moment,
                vec![],
                "1984-11-11T12:31:00",
            ),
            (
                F::TruncateLocalTime,
                "second",
                &clock,
                number("nanosecond", 2),
                "12:31:14.000000002",
            ),
            (
                F::TruncateLocalTime,
                "microsecond",
                &clock,
                number("nanosecond", 2),
                "12:31:14.645876002",
            ),
            (
                F::TruncateLocalTime,
                "microsecond",
                &clock,
                number("millisecond", 2),
                "12:31:14.002876",
            ),
            (
                F::TruncateTime,
                "millisecond",
                &clock,
                number("nanosecond", 2),
                "12:31:14.645000002-01:00",
            ),
            (F::TruncateTime, "day", &local, vec![], "00:00:00Z"),
        ] {
            let args = [
                Value::Text(unit.to_owned()),
                when.clone(),
                Value::Record(fields),
            ];
            let found = told(function, &args);
            assert_eq!(found.as_deref(), Ok(wanted), "{unit} {when}");
            if args[2] == Value::Record(Vec::new()) {
                assert_eq!(told(function, &args[..2]).as_deref(), Ok(wanted));
            }
        }
    }

    #[test]
    fn what_has_no_such_unit_began_at_no_time() {
        let moment = made(C::ZonedDatetime, "1984-11-11T12:31:14.645876123-01:00");
        let day = made(C::Date, "2017-10-11");
        let clock = made(C::ZonedTime, "12:31:14.645876123-01:00");
        for (function, unit, when) in [
            (F::TruncateDate, "hour", &moment),
            (F::TruncateDatetime, "hour", &day),
            (F::TruncateTime, "month", &clock),
            (F::TruncateDate, "day", &clock),
            (F::TruncateTime, "fortnight", &clock),
            (F::TruncateDate, "day", &Value::Int64(1)),
        ] {
            let args = [Value::Text(unit.to_owned()), when.clone()];
            assert!(told(function, &args).is_err(), "{unit} {when}");
        }
    }

    #[test]
    fn it_is_told_how_long_it_is() {
        let day = |text| made(C::Date, text);
        let local = |text| made(C::LocalDatetime, text);
        let zoned = |text| made(C::ZonedDatetime, text);
        let clock = |text| made(C::LocalTime, text);
        for (from, to, wanted) in [
            (
                day("1984-10-11"),
                day("2015-06-24"),
                ["P30Y8M13D", "P30Y8M", "P11213D", "P11213D"],
            ),
            (
                day("2018-07-21"),
                zoned("2016-07-21T21:40:32.142+01:00"),
                [
                    "P-1Y-11M-30DT-2H-19M-27.858S",
                    "P-1Y-11M",
                    "P-729D",
                    "P-729DT-2H-19M-27.858S",
                ],
            ),
            (
                zoned("2014-07-21T21:40:36.143+02:00"),
                zoned("2015-07-21T21:40:32.142+01:00"),
                ["P1YT59M55.999S", "P1Y", "P365D", "P365DT59M55.999S"],
            ),
            (
                zoned("2014-07-21T21:40:36.143+02:00"),
                local("2016-07-21T21:45:22.142"),
                ["P2YT4M45.999S", "P2Y", "P731D", "P731DT4M45.999S"],
            ),
            (
                day("2015-01-31"),
                day("2015-03-01"),
                ["P1M1D", "P1M", "P29D", "P29D"],
            ),
            (
                day("1984-10-11"),
                clock("16:30:00"),
                ["PT16H30M", "P0D", "P0D", "PT16H30M"],
            ),
            (
                clock("14:30:00"),
                day("2015-06-24"),
                ["PT-14H-30M", "P0D", "P0D", "PT-14H-30M"],
            ),
            (
                made(C::ZonedTime, "14:30:00Z"),
                made(C::ZonedTime, "16:30:00+01:00"),
                ["PT1H", "P0D", "P0D", "PT1H"],
            ),
            (
                local("2018-07-21T21:40:32"),
                local("2016-07-21T21:40:32"),
                ["P-2Y", "P-2Y", "P-730D", "P-730D"],
            ),
        ] {
            let args = [from, to];
            let each = [F::Between, F::InMonths, F::InDays, F::InSeconds];
            for (function, wanted) in each.into_iter().zip(wanted) {
                let found = eval_cypher_function(function, &args);
                let text = found.map(|found| match found {
                    Value::Duration(months, nanos) => {
                        leaph_gql::value::temporal::format_duration(months, nanos)
                    }
                    other => other.to_string(),
                });
                assert_eq!(text.as_deref(), Ok(wanted), "{args:?}");
            }
        }
        let wrong = [day("1984-10-11"), Value::Int64(1)];
        assert!(told(F::Between, &wrong).is_err());
        assert_eq!(
            eval_cypher_function(F::Between, &[wrong[0].clone(), Value::Null]),
            Ok(Value::Null)
        );
    }

    #[test]
    fn a_moment_is_counted_from_1970() {
        for (function, args, wanted) in [
            (F::FromEpoch, &[10, 5][..], (10, 5)),
            (F::FromEpoch, &[10, -1], (9, 999_999_999)),
            (F::FromEpochMillis, &[1_234], (1, 234_000_000)),
            (F::FromEpochMillis, &[-1], (-1, 999_000_000)),
        ] {
            let args: Vec<_> = args.iter().copied().map(Value::Int64).collect();
            let found = eval_cypher_function(function, &args);
            assert_eq!(found, Ok(Value::ZonedDateTime(wanted.0, wanted.1, 0)));
        }
        let far = [Value::Int64(i64::MAX), Value::Int64(1_000_000_000)];
        assert!(eval_cypher_function(F::FromEpoch, &far).is_err());
    }
}
