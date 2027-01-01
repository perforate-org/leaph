//! Dates, times and durations as GQL writes and makes them: `DATE '2026-01-02'`,
//! `DATE({year: 2026, month: 1, day: 2})`, `DURATION_BETWEEN(…)`.

pub(crate) mod calendar;
mod fields;
mod iso;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, DurationQualifier, Expr, ExprKind, Keyword, ValueType};
use leaph_gql::postgres::PostgresFunction;

use crate::cast::eval_cast_expr;
use crate::postgres::eval_postgres_function;
use crate::postgres::zone::Zone;
use crate::scalar::ExprEvaluationError;
use crate::temporal::{Clock, Moment, combined, has_zone};
use fields::Fields;

const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// What a literal or a function of a date, a time or a duration makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Constructor {
    /// `DATE`
    Date,
    /// `TIME`, whose zone is as its text has one or not.
    Time,
    /// `LOCAL_TIME`
    LocalTime,
    /// `ZONED_TIME`
    ZonedTime,
    /// `DATETIME` and `TIMESTAMP`, whose zone is as their text has one or not.
    Datetime,
    /// `LOCAL_DATETIME`
    LocalDatetime,
    /// `ZONED_DATETIME`
    ZonedDatetime,
    /// `DURATION`
    Duration,
}

impl Constructor {
    /// What `kind` makes, and of what, if it is one of these. Of nothing it makes what it is now.
    #[must_use]
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "no other expression makes one of these"
    )]
    pub fn of(kind: &ExprKind) -> Option<(Self, &[Expr])> {
        Some(match kind {
            ExprKind::DateLiteral(of) | ExprKind::DateFunction(of) => (Self::Date, of),
            ExprKind::TimeLiteral(of) | ExprKind::TimeFunction(of) => (Self::Time, of),
            ExprKind::LocalTimeFunction(of) => (Self::LocalTime, of),
            ExprKind::ZonedTimeFunction(of) => (Self::ZonedTime, of),
            ExprKind::DatetimeLiteral(of) | ExprKind::TimestampLiteral(of) => (Self::Datetime, of),
            ExprKind::LocalDatetimeFunction(of) => (Self::LocalDatetime, of),
            ExprKind::ZonedDatetimeFunction(of) => (Self::ZonedDatetime, of),
            ExprKind::DurationLiteral(of) | ExprKind::DurationFunction(of) => (Self::Duration, of),
            _ => return None,
        })
    }

    /// What it is called in a query.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Date => "DATE",
            Self::Time => "TIME",
            Self::LocalTime => "LOCAL_TIME",
            Self::ZonedTime => "ZONED_TIME",
            Self::Datetime => "DATETIME",
            Self::LocalDatetime => "LOCAL_DATETIME",
            Self::ZonedDatetime => "ZONED_DATETIME",
            Self::Duration => "DURATION",
        }
    }

    /// What says the same as it does of nothing, which is what it is now. There is no duration now.
    #[must_use]
    pub const fn now(self) -> Option<ExprKind> {
        Some(match self {
            Self::Date => ExprKind::CurrentDate,
            Self::Time | Self::ZonedTime => ExprKind::CurrentTime,
            Self::LocalTime => ExprKind::CurrentLocalTime,
            Self::Datetime | Self::ZonedDatetime => ExprKind::CurrentTimestamp,
            Self::LocalDatetime => ExprKind::CurrentLocalTimestamp,
            Self::Duration => return None,
        })
    }

    /// What it makes of `value`: a text, a record of its fields, or another date or time that has
    /// what it is to have. `NULL` of `NULL`.
    ///
    /// A date is told by a `year` and, each the least that it may be where it is left out, a `month`
    /// and a `day`, a `week` and a `dayOfWeek`, a `quarter` and a `dayOfQuarter`, or an
    /// `ordinalDay`. What a record leaves out is that of its `date`, `time` or `datetime`, if it has
    /// one of these. Its `timezone` is an offset or a name of the IANA database, of which only the
    /// offset is kept.
    ///
    /// # Errors
    ///
    /// Returns the [`ExprEvaluationError`] that says why there is none.
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "any other value is cast to what it makes"
    )]
    pub fn make(self, value: Value) -> Result<Value, ExprEvaluationError> {
        match &value {
            Value::Record(fields) => return self.of_fields(Fields::of(fields)),
            Value::Text(text) => {
                if let Some(made) = self.of_text(text) {
                    return made;
                }
            }
            _ => {}
        }
        let target = self.target(&value);
        eval_cast_expr(value, &target)
    }

    /// What it makes of a text in a form of ISO 8601.
    fn of_text(self, text: &str) -> Option<Result<Value, ExprEvaluationError>> {
        if self == Self::Duration {
            let (months, nanos) = iso::duration(text)?;
            return Some(Ok(Value::Duration(months, nanos)));
        }
        let (days, clock) = match (self.has_date(), self.has_time()) {
            (true, false) => (Some(iso::date(text)?), None),
            (false, _) => (None, Some(iso::time(text)?)),
            (true, true) => {
                let (date, time) = text.split_once(['T', 't', ' ']).unwrap_or((text, "00"));
                (Some(iso::date(date)?), Some(iso::time(time)?))
            }
        };
        let (nanos, zone) = clock.unwrap_or((0, None));
        // What is asked to have no zone is not to be given one.
        let is_unfit = zone.is_some() && self.zone() == Zoning::Never;
        (!is_unfit).then(|| self.built(Parts { days, nanos, zone }))
    }

    /// The type of what it makes of `value`.
    fn target(self, value: &Value) -> ValueType {
        let has_zone = matches!(value, Value::Text(text) if names_zone(text));
        match self {
            Self::Date => ValueType::Date,
            Self::ZonedTime => zoned_time(),
            Self::Time if has_zone => zoned_time(),
            Self::Time | Self::LocalTime => ValueType::LocalTime {
                keyword: Keyword::new("LOCAL TIME"),
                precision: None,
            },
            Self::ZonedDatetime => zoned_datetime(),
            Self::Datetime if has_zone => zoned_datetime(),
            Self::Datetime | Self::LocalDatetime => ValueType::LocalDateTime {
                keyword: Keyword::new("LOCAL DATETIME"),
                precision: None,
            },
            Self::Duration => ValueType::Duration,
        }
    }

    /// Whether what it makes has a date.
    const fn has_date(self) -> bool {
        matches!(
            self,
            Self::Date | Self::Datetime | Self::LocalDatetime | Self::ZonedDatetime
        )
    }

    /// Whether what it makes has a time of day.
    const fn has_time(self) -> bool {
        !matches!(self, Self::Date | Self::Duration)
    }

    /// Whether what it makes has a zone.
    const fn zone(self) -> Zoning {
        match self {
            Self::Date | Self::LocalTime | Self::LocalDatetime | Self::Duration => Zoning::Never,
            Self::Time | Self::Datetime => Zoning::IfTold,
            Self::ZonedTime | Self::ZonedDatetime => Zoning::Always,
        }
    }

    /// What `fields` say, and where they say nothing what the date or time among them does.
    fn of_fields(self, mut fields: Fields<'_>) -> Result<Value, ExprEvaluationError> {
        if self == Self::Duration {
            let made = fields.lasting()?;
            fields.none_left(&made)?;
            return Ok(made);
        }
        let zone = match self.zone() {
            Zoning::Never => None,
            Zoning::IfTold | Zoning::Always => fields.zone()?,
        };
        let whole = fields.value("datetime");
        let day = self.has_date().then(|| fields.value("date")).flatten();
        let time = self.has_time().then(|| fields.value("time")).flatten();
        if whole.is_some() && (day.is_some() || time.is_some()) {
            return Err(INVALID);
        }
        // The day that it is elsewhere is another one.
        let day = match (day, whole) {
            (Some(day), _) => Some(Shown::of(day, None, None)?),
            (None, Some(whole)) => Some(Shown::of(whole, zone.as_ref(), None)?),
            (None, None) => None,
        };
        let day = day.map(|day| day.day.ok_or(INVALID)).transpose()?;
        let days = if self.has_date() {
            Some(fields.day(day)?)
        } else {
            None
        };
        let time = time.or(whole);
        let time = time.map(|time| Shown::of(time, zone.as_ref(), days));
        let time = time.transpose()?;
        let clock = time.map(|time| time.clock.ok_or(INVALID)).transpose()?;
        let parts = Parts {
            days,
            nanos: if self.has_time() {
                fields.clock(clock)?
            } else {
                0
            },
            zone: zone.or_else(|| {
                time.and_then(|time| time.ahead)
                    .map(|ahead| Zone::Fixed(i64::from(ahead)))
            }),
        };
        let made = self.built(parts)?;
        fields.none_left(&made)?;
        Ok(made)
    }

    /// What `fields` make of when a day, an hour or the like began: what this shows, in place of
    /// what it says itself. A `timezone` leaves it at the same time of day.
    #[cfg(feature = "cypher")]
    pub(crate) fn begun_at(
        self,
        (days, nanos): (Option<i32>, u64),
        ahead: Option<i32>,
        fields: &[(String, Value)],
    ) -> Result<Value, ExprEvaluationError> {
        let mut fields = Fields::of(fields);
        let zone = match self.zone() {
            Zoning::Never => None,
            Zoning::IfTold | Zoning::Always => fields.zone()?,
        };
        let days = match (self.has_date(), days) {
            (true, Some(days)) => Some(fields.day(Some(days))?),
            (true, None) => return Err(INVALID),
            (false, _) => None,
        };
        let parts = Parts {
            days,
            nanos: if self.has_time() {
                fields.clock_within(nanos)?
            } else {
                0
            },
            zone: zone.or_else(|| ahead.map(|ahead| Zone::Fixed(i64::from(ahead)))),
        };
        let made = self.built(parts)?;
        fields.none_left(&made)?;
        Ok(made)
    }

    /// The value that has `parts`.
    fn built(self, parts: Parts) -> Result<Value, ExprEvaluationError> {
        let Parts { days, nanos, zone } = parts;
        let zone = match self.zone() {
            Zoning::Never => None,
            Zoning::IfTold => zone,
            Zoning::Always => Some(zone.unwrap_or(Zone::Fixed(0))),
        };
        let Some(days) = days else {
            let Some(zone) = zone else {
                return Ok(Value::LocalTime(nanos));
            };
            // Where clocks are changed each year, the day would tell.
            let ahead = zone.always().ok_or(INVALID)?;
            let ahead = i32::try_from(ahead).map_err(|_| INVALID)?;
            return Ok(Value::ZonedTime(nanos, ahead));
        };
        if !self.has_time() {
            return Ok(Value::Date(days));
        }
        let moment = Moment::at((days, nanos)).ok_or(INVALID)?;
        let Some(zone) = zone else {
            return Ok(moment.local());
        };
        let ahead = moment.utc().and_then(|local| zone.showing(local));
        let ahead = ahead.and_then(|ahead| i32::try_from(ahead).ok());
        let zoned = ahead.and_then(|ahead| moment.on(ahead).zoned());
        zoned.ok_or(INVALID)
    }
}

/// Whether a date or a time is told with a zone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Zoning {
    Never,
    IfTold,
    Always,
}

/// What a date or a time is made of.
struct Parts {
    days: Option<i32>,
    nanos: u64,
    zone: Option<Zone>,
}

/// What a date or a time shows.
#[derive(Clone, Copy)]
struct Shown {
    day: Option<i32>,
    clock: Option<u64>,
    /// The seconds that its clock is ahead of UTC, if it says so.
    ahead: Option<i32>,
}

impl Shown {
    /// What `value` shows, or, if it has a zone, what clocks show then where `zone` is. A time of
    /// day is that of `day`, if this is known.
    fn of(
        value: &Value,
        zone: Option<&Zone>,
        day: Option<i32>,
    ) -> Result<Self, ExprEvaluationError> {
        let has_zone = has_zone(value);
        let zone = zone.filter(|_| has_zone);
        let shown = if let Some(moment) = Moment::of(value) {
            let moment = zone.map_or(Some(moment), |zone| {
                let ahead = zone.at(moment.utc()?)?;
                moment.moved_to(i32::try_from(ahead).ok()?)
            });
            let has_time = !matches!(value, Value::Date(_));
            moment.and_then(|moment| {
                let (day, clock) = moment.shown()?;
                let (day, clock) = (Some(day), has_time.then_some(clock));
                let ahead = has_zone.then(|| moment.offset());
                Some(Self { day, clock, ahead })
            })
        } else {
            let clock = Clock::of(value).ok_or(INVALID)?;
            let clock = zone.map_or(Some(clock), |zone| {
                let moment = day.and_then(|day| Moment::at((day, clock.nanos())));
                let ahead = moment.map_or_else(
                    || zone.always(),
                    |moment| zone.at(moment.on(clock.offset()).utc()?),
                );
                clock.told(i32::try_from(ahead?).ok()?)
            });
            clock.map(|clock| Self {
                day: None,
                clock: Some(clock.nanos()),
                ahead: has_zone.then(|| clock.offset()),
            })
        };
        shown.ok_or(INVALID)
    }
}

/// How long it is from `start` to `end`: in whole months where `qualifier` says `YEAR TO MONTH`, and
/// otherwise in days and parts of them. It is less than nothing if `end` comes first, and `NULL` if
/// one of them is.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for two that are not of a kind, and
/// [`ExprEvaluationError::Beyond`] where it is too long.
pub fn duration_between(
    start: &Value,
    end: &Value,
    qualifier: Option<DurationQualifier>,
) -> Result<Value, ExprEvaluationError> {
    if [start, end].contains(&&Value::Null) {
        return Ok(Value::Null);
    }
    if [start, end]
        .iter()
        .any(|when| matches!(when, Value::Duration(..)))
    {
        return Err(INVALID);
    }
    match qualifier {
        Some(DurationQualifier::YearToMonth) => {
            let age = [end.clone(), start.clone()];
            let age = eval_postgres_function(PostgresFunction::Age, &age)?;
            let Value::Duration(months, _) = age else {
                return Err(INVALID);
            };
            Ok(Value::Duration(months, 0))
        }
        Some(DurationQualifier::DayToSecond) | None => combined(end, BinaryOp::Sub, start),
    }
}

/// Whether the time in `text` says which zone it is of.
fn names_zone(text: &str) -> bool {
    let time = text.find(':').and_then(|at| text.get(at..));
    time.is_some_and(|time| time.contains(['Z', 'z', '+', '-']))
}

fn zoned_time() -> ValueType {
    ValueType::ZonedTime {
        keyword: Keyword::new("ZONED TIME"),
        precision: None,
    }
}

fn zoned_datetime() -> ValueType {
    ValueType::ZonedDateTime {
        keyword: Keyword::new("ZONED DATETIME"),
        precision: None,
    }
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::DurationQualifier::{DayToSecond, YearToMonth};
    use leaph_gql::ast::ExprKind;

    use super::{Constructor, duration_between};

    const DAY: i64 = 86_400_000_000_000;

    fn made(by: Constructor, text: &str) -> Value {
        let made = by.make(Value::Text(text.to_owned()));
        made.unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    #[test]
    fn it_is_called_as_it_is_written_and_is_now_what_it_makes() {
        let every = [
            (Constructor::Date, ExprKind::CurrentDate),
            (Constructor::Time, ExprKind::CurrentTime),
            (Constructor::ZonedTime, ExprKind::CurrentTime),
            (Constructor::LocalTime, ExprKind::CurrentLocalTime),
            (Constructor::Datetime, ExprKind::CurrentTimestamp),
            (Constructor::ZonedDatetime, ExprKind::CurrentTimestamp),
            (Constructor::LocalDatetime, ExprKind::CurrentLocalTimestamp),
        ];
        for (constructor, now) in every {
            let name = constructor.name();
            assert_eq!(constructor.now(), Some(now), "{name}");
            let read = leaph_gql::parser::parse(&format!("RETURN {name}()"));
            assert!(read.is_ok(), "{name}: {read:?}");
        }
        assert_eq!(Constructor::Duration.now(), None);
    }

    fn record(fields: &[(&str, i64)]) -> Value {
        let fields = fields.iter();
        let fields = fields.map(|(name, value)| ((*name).to_owned(), Value::Int64(*value)));
        Value::Record(fields.collect())
    }

    #[test]
    fn a_text_says_whether_it_has_a_zone() {
        for (by, text, value) in [
            (Constructor::Date, "1970-01-02", Value::Date(1)),
            (
                Constructor::Time,
                "00:00:01",
                Value::LocalTime(1_000_000_000),
            ),
            (
                Constructor::Time,
                "01:00:00+01:00",
                Value::ZonedTime(3_600_000_000_000, 3600),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00",
                Value::LocalDateTime(86_400, 0),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00-01:00",
                Value::ZonedDateTime(90_000, 0, -3600),
            ),
            (
                Constructor::Datetime,
                "1970-01-02T00:00:00Z",
                Value::ZonedDateTime(86_400, 0, 0),
            ),
            (
                Constructor::Duration,
                "P1Y2M3D",
                Value::Duration(14, 3 * DAY),
            ),
        ] {
            assert_eq!(made(by, text), value, "{text}");
        }
        assert!(
            Constructor::Date
                .make(Value::Text("2026-02-30".to_owned()))
                .is_err()
        );
        assert_eq!(Constructor::Date.make(Value::Null), Ok(Value::Null));
    }

    #[test]
    fn a_record_says_it_field_by_field() {
        let date = [("year", 2026), ("month", 2), ("day", 3)];
        assert_eq!(
            Constructor::Date.make(record(&date)),
            Ok(made(Constructor::Date, "2026-02-03"))
        );
        assert_eq!(
            Constructor::Date.make(record(&[("Year", 2026)])),
            Ok(made(Constructor::Date, "2026-01-01"))
        );
        let whole = [
            &date[..],
            &[("hour", 4), ("millisecond", 5), ("nanosecond", 6)],
        ]
        .concat();
        assert_eq!(
            Constructor::LocalDatetime.make(record(&whole)),
            Ok(made(Constructor::Datetime, "2026-02-03T04:00:00.005000006"))
        );
        assert_eq!(
            Constructor::LocalTime.make(record(&[("hour", 4), ("minute", 5), ("second", 6)])),
            Ok(made(Constructor::Time, "04:05:06"))
        );
        let long = [("years", 1), ("months", -2), ("weeks", 1), ("seconds", 2)];
        assert_eq!(
            Constructor::Duration.make(record(&long)),
            Ok(Value::Duration(10, 7 * DAY + 2_000_000_000))
        );
        for (by, wrong) in [
            (Constructor::Date, &[("month", 1)][..]),
            (Constructor::Date, &[("year", 2026), ("month", 13)]),
            (Constructor::Date, &[("year", 2026), ("hour", 1)]),
            (Constructor::Date, &[("year", 2026), ("year", 2026)]),
            (Constructor::LocalTime, &[("millisecond", 1000)]),
            (Constructor::Duration, &[("year", 1)]),
            (Constructor::Duration, &[("weeks", i64::MAX)]),
        ] {
            assert!(by.make(record(wrong)).is_err(), "{wrong:?}");
        }
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    /// What `by` makes of `fields`, and of `of` under the name that comes with it.
    fn told(
        by: Constructor,
        of: &[(&str, &Value)],
        fields: &[(&str, i64)],
    ) -> Result<String, String> {
        let of = of
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).clone()));
        let fields = fields
            .iter()
            .map(|(name, number)| ((*name).to_owned(), Value::Int64(*number)));
        let record = Value::Record(of.chain(fields).collect());
        let made = by.make(record).map(|made| made.to_string());
        made.map_err(|error| error.to_string())
    }

    #[test]
    fn a_day_is_told_by_a_week_a_quarter_or_a_year() {
        let sunday = made(Constructor::Date, "1984-11-11");
        let monday = made(Constructor::Date, "1816-12-30");
        let last = made(Constructor::Date, "1816-12-31");
        for (base, fields, wanted) in [
            (None, &[("year", 1816), ("week", 52)][..], "1816-12-23"),
            (None, &[("year", 1817), ("week", 1)], "1816-12-30"),
            (None, &[("year", 1818), ("week", 53)], "1818-12-28"),
            (
                None,
                &[("dayOfWeek", 2), ("year", 1817), ("week", 1)],
                "1816-12-31",
            ),
            (
                Some(&monday),
                &[("week", 2), ("dayOfWeek", 3)],
                "1817-01-08",
            ),
            (Some(&last), &[("week", 2)], "1817-01-07"),
            (Some(&last), &[("dayOfWeek", 7)], "1817-01-05"),
            (None, &[("year", 1984), ("ordinalDay", 202)], "1984-07-20"),
            (
                None,
                &[("year", 1984), ("quarter", 3), ("dayOfQuarter", 45)],
                "1984-08-14",
            ),
            (None, &[("year", 1984), ("quarter", 3)], "1984-07-01"),
            (Some(&sunday), &[], "1984-11-11"),
            (Some(&sunday), &[("year", 28)], "0028-11-11"),
            (Some(&sunday), &[("day", 28)], "1984-11-28"),
            (Some(&sunday), &[("week", 1)], "1984-01-08"),
            (Some(&sunday), &[("ordinalDay", 28)], "1984-01-28"),
            (Some(&sunday), &[("quarter", 3)], "1984-08-11"),
            (Some(&sunday), &[("dayOfQuarter", 1)], "1984-10-01"),
        ] {
            let base: Vec<_> = base.map(|base| ("date", base)).into_iter().collect();
            let found = told(Constructor::Date, &base, fields);
            assert_eq!(found.as_deref(), Ok(wanted), "{fields:?}");
        }
        for (fields, wrong) in [
            (&[("year", 1817), ("week", 53)][..], "1817-W53-1"),
            (&[("year", 1817), ("week", 0)], "1817-W00-1"),
            (
                &[("year", 1817), ("week", 1), ("dayOfWeek", 8)],
                "1817-W01-8",
            ),
            (&[("year", 1817), ("ordinalDay", 366)], "1817-366"),
            (&[("year", 1817), ("ordinalDay", 0)], "1817-000"),
            (&[("year", 1817), ("quarter", 5)], "1817-Q5"),
            (
                &[("year", 1817), ("quarter", 1), ("dayOfQuarter", 91)],
                "1817-Q1",
            ),
        ] {
            let wanted = format!("date field value out of range: {wrong}");
            assert_eq!(told(Constructor::Date, &[], fields), Err(wanted));
        }
        let both = told(
            Constructor::Date,
            &[],
            &[("year", 1817), ("week", 1), ("day", 1)],
        );
        let wanted = "unit \"day\" not recognized for type date".to_owned();
        assert_eq!(both, Err(wanted));
    }

    #[test]
    fn a_time_is_told_by_another_and_by_a_zone() {
        use Constructor as C;
        let clock = made(C::LocalTime, "12:31:14.645876123");
        let early = made(C::ZonedTime, "12:31:14.645876+01:00");
        let day = made(C::Date, "1984-10-11");
        let moment = made(C::ZonedDatetime, "1984-10-11T12:00:00+01:00");
        let five = text("+05:00");
        for (by, of, fields, wanted) in [
            (
                C::LocalTime,
                &[("time", &clock)][..],
                &[("second", 42)][..],
                "12:31:42.645876123",
            ),
            (
                C::LocalTime,
                &[("time", &clock)],
                &[("millisecond", 1)],
                "12:31:14.001",
            ),
            (C::LocalTime, &[("time", &moment)], &[], "12:00:00"),
            (
                C::ZonedTime,
                &[("time", &clock)],
                &[],
                "12:31:14.645876123Z",
            ),
            (
                C::ZonedTime,
                &[("time", &early), ("timezone", &five)],
                &[("second", 42)],
                "16:31:42.645876+05:00",
            ),
            (
                C::Time,
                &[("timezone", &five)],
                &[("hour", 4)],
                "04:00:00+05:00",
            ),
            (
                C::LocalDatetime,
                &[("date", &moment), ("time", &early)],
                &[("day", 28)],
                "1984-10-28T12:31:14.645876",
            ),
            (
                C::ZonedDatetime,
                &[("date", &moment)],
                &[("hour", 10)],
                "1984-10-11T10:00:00Z",
            ),
            (
                C::ZonedDatetime,
                &[("date", &day), ("time", &moment)],
                &[],
                "1984-10-11T12:00:00+01:00",
            ),
            (
                C::ZonedDatetime,
                &[("date", &day), ("time", &early), ("timezone", &five)],
                &[],
                "1984-10-11T16:31:14.645876+05:00",
            ),
            (
                C::ZonedDatetime,
                &[("datetime", &moment), ("timezone", &text("-12:00"))],
                &[("second", 42)],
                "1984-10-10T23:00:42-12:00",
            ),
            (
                C::Datetime,
                &[("datetime", &moment)],
                &[],
                "1984-10-11T12:00:00+01:00",
            ),
        ] {
            let found = told(by, of, fields);
            assert_eq!(found.as_deref(), Ok(wanted), "{of:?} {fields:?}");
        }
        for (by, of) in [
            (C::Date, &[("date", &clock)][..]),
            (C::LocalTime, &[("time", &day)]),
            (C::LocalTime, &[("timezone", &five)]),
            (C::ZonedTime, &[("timezone", &text("Nowhere"))]),
            (C::ZonedTime, &[("timezone", &day)]),
            (C::ZonedDatetime, &[("datetime", &moment), ("date", &day)]),
            (C::ZonedDatetime, &[("time", &early)]),
        ] {
            assert!(told(by, of, &[]).is_err(), "{of:?}");
        }
    }

    #[cfg(feature = "zones")]
    #[test]
    fn a_zone_that_has_a_name_is_as_far_ahead_as_it_is_then() {
        use Constructor as C;
        for (written, wanted) in [
            (
                "1984-07-20T12:00[Europe/Stockholm]",
                "1984-07-20T12:00:00+02:00",
            ),
            (
                "1984-10-11T12:00[Europe/Stockholm]",
                "1984-10-11T12:00:00+01:00",
            ),
            (
                "1984-10-11T12:00-04[America/New_York]",
                "1984-10-11T12:00:00-04:00",
            ),
        ] {
            assert_eq!(made(C::ZonedDatetime, written).to_string(), wanted);
        }
        let moment = made(C::ZonedDatetime, "1984-10-11T12:00+01:00");
        let zone = text("Pacific/Honolulu");
        let of = [("datetime", &moment), ("timezone", &zone)];
        let found = told(C::ZonedDatetime, &of, &[("day", 28)]);
        assert_eq!(found.as_deref(), Ok("1984-10-28T01:00:00-10:00"));
        // What time it is there depends on the day.
        let summer = text("Europe/Stockholm");
        assert!(told(C::ZonedTime, &[("timezone", &summer)], &[]).is_err());
        assert!(told(C::ZonedTime, &[("timezone", &zone)], &[]).is_ok());
    }

    #[test]
    fn a_text_may_leave_out_signs_and_parts() {
        use Constructor as C;
        for (by, written, wanted) in [
            (C::Date, "20150721", "2015-07-21"),
            (C::Date, "2015-07", "2015-07-01"),
            (C::Date, "201507", "2015-07-01"),
            (C::Date, "2015-W30-2", "2015-07-21"),
            (C::Date, "2015W302", "2015-07-21"),
            (C::Date, "2015-W30", "2015-07-20"),
            (C::Date, "2015W30", "2015-07-20"),
            (C::Date, "2015-202", "2015-07-21"),
            (C::Date, "2015202", "2015-07-21"),
            (C::Date, "2015", "2015-01-01"),
            (C::Date, "-0043-03-15", "-0043-03-15"),
            (C::LocalTime, "214032.142", "21:40:32.142"),
            (C::LocalTime, "21:40", "21:40:00"),
            (C::LocalTime, "2140", "21:40:00"),
            (C::LocalTime, "21", "21:00:00"),
            (C::ZonedTime, "21:40:32.142+0100", "21:40:32.142+01:00"),
            (C::ZonedTime, "214032.142Z", "21:40:32.142Z"),
            (C::ZonedTime, "2140-02", "21:40:00-02:00"),
            (C::ZonedTime, "22+18:00", "22:00:00+18:00"),
            (C::LocalDatetime, "2015-W30-2T214032", "2015-07-21T21:40:32"),
            (C::LocalDatetime, "2015T21", "2015-01-01T21:00:00"),
            (C::LocalDatetime, "2015-07-21", "2015-07-21T00:00:00"),
            (
                C::ZonedDatetime,
                "2015202T21-01:30",
                "2015-07-21T21:00:00-01:30",
            ),
        ] {
            assert_eq!(made(by, written).to_string(), wanted, "{written}");
        }
        for (by, wrong) in [
            (C::Date, "2015-7"),
            (C::Date, "2015-W54"),
            (C::Date, "2015-W30-8"),
            (C::Date, "+015"),
            (C::LocalTime, "24"),
            (C::LocalTime, "21:60"),
            (C::LocalTime, "21:40.5"),
            (C::ZonedTime, "21:40[Nowhere]"),
        ] {
            let found = by.make(text(wrong));
            assert!(found.is_err(), "{wrong} {found:?}");
        }
    }

    #[test]
    fn a_part_of_a_duration_goes_to_the_shorter_ones() {
        for (written, months, nanos) in [
            ("P5M1.5D", 5, DAY + DAY / 2),
            ("P0.75M", 0, 22 * DAY + 71_509_500_000_000),
            ("PT0.75M", 0, 45_000_000_000),
            ("P2.5W", 0, 17 * DAY + DAY / 2),
            (
                "P1Y-1.5M",
                11,
                -(15 * DAY + 5 * 3_600_000_000_000 + 873_000_000_000),
            ),
            (
                "P2012-02-02T14:37:21.545",
                2012 * 12 + 2,
                2 * DAY + 52_641_545_000_000,
            ),
        ] {
            let found = made(Constructor::Duration, written);
            assert_eq!(found, Value::Duration(months, nanos), "{written}");
        }
        let record = [
            ("years", 12.5),
            ("months", 5.5),
            ("days", 14.5),
            ("hours", 0.1),
        ]
        .map(|(name, count)| (name.to_owned(), Value::Float64(count)));
        let found = Constructor::Duration.make(Value::Record(record.to_vec()));
        let half = 1_314_873_000_000_000;
        let wanted = Value::Duration(155, half + 14 * DAY + DAY / 2 + 360_000_000_000);
        assert_eq!(found, Ok(wanted));
        for wrong in ["P1.5", "P1X", "PT1D", "P2012-02", "P.5D", "P1M2012-02-02"] {
            assert!(Constructor::Duration.make(text(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn what_is_between_two_is_from_the_first_to_the_second() {
        let date = |text| made(Constructor::Date, text);
        let time = |text| made(Constructor::Datetime, text);
        for (start, end, by, wanted) in [
            (date("2025-01-01"), date("2025-02-15"), None, (0, 45 * DAY)),
            (
                date("2025-02-15"),
                date("2025-01-01"),
                Some(DayToSecond),
                (0, -45 * DAY),
            ),
            (
                date("2024-01-01"),
                date("2025-07-13"),
                Some(YearToMonth),
                (18, 0),
            ),
            (
                date("2025-01-31"),
                date("2025-02-28"),
                Some(YearToMonth),
                (0, 0),
            ),
            (
                date("2025-07-13"),
                date("2024-01-01"),
                Some(YearToMonth),
                (-18, 0),
            ),
            (
                time("2025-01-01T00:00:00"),
                time("2025-01-01T00:00:01"),
                None,
                (0, 1_000_000_000),
            ),
            (
                time("2025-01-01T09:00:00+09:00"),
                time("2025-01-01T00:00:00Z"),
                None,
                (0, 0),
            ),
        ] {
            let between = duration_between(&start, &end, by);
            assert_eq!(
                between,
                Ok(Value::Duration(wanted.0, wanted.1)),
                "{start} {end}"
            );
        }
        let day = date("2025-01-01");
        assert_eq!(duration_between(&day, &Value::Null, None), Ok(Value::Null));
        for wrong in [
            Value::Int64(1),
            Value::Duration(0, 1),
            made(Constructor::Time, "01:02:03"),
        ] {
            assert!(duration_between(&day, &wrong, None).is_err(), "{wrong}");
        }
    }
}
