//! What the functions that PostgreSQL has and GQL does not give, by PostgreSQL's rules.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a value of any kind that a rule does not name is refused"
)]

mod array;
mod bytes;
mod digest;
mod domain;
mod hash;
mod label;
mod math;
mod network;
mod number;
mod ordered;
mod pattern;
mod search;
mod session;
mod template;
mod text;
mod vector;
mod when;
pub(crate) mod zone;

use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::postgres::{PostgresFunction, TimeField, quoted_name};
use leaph_gql::spelling::Kind;

use crate::attempt::attempted;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, cast_to_decimal, eval_quotient_expr};
use crate::wrong::{Raised, Unknown};
use number::Cut;
use pattern::Case;
use zone::Zone;

pub(crate) use bytes::of_digits;
pub use search::NotSearched;
pub use session::SessionZone;
pub(crate) use session::each;

/// An operand of a kind that the function does not take.
const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// The field called `name`, which is asked of `when`.
fn time_field(name: &str, when: &Value) -> Result<TimeField, ExprEvaluationError> {
    TimeField::named(name).ok_or_else(|| Unknown::Unit(name.to_owned(), Kind::of(when)).error())
}

/// What `made` of the field `name` of `when`, where that it is none of it is told as `none`.
pub(crate) fn with_field<T>(
    (name, when): (&str, &Value),
    none: fn(String, Kind) -> Unknown,
    made: impl FnOnce(TimeField) -> Result<T, ExprEvaluationError>,
) -> Result<T, ExprEvaluationError> {
    let kind = Kind::of(when);
    let is_time = kind.is_time() || matches!(when, Value::Duration(..));
    made(time_field(name, when)?).map_err(|why| match why {
        ExprEvaluationError::InvalidValue if is_time => none(name.to_owned(), kind).error(),
        other => other,
    })
}

/// How long a series may be: it is an array, which is all there at once.
const LONGEST: usize = 1_000_000;

/// Has `items` have `item` at `place`, after as many of `filling` as it takes.
///
/// # Errors
///
/// [`ExprEvaluationError::NumericOverflow`] when they are too many then.
pub(crate) fn put_at<T: Clone>(
    items: &mut Vec<T>,
    place: usize,
    item: T,
    filling: T,
) -> Result<(), ExprEvaluationError> {
    if let Some(there) = items.get_mut(place) {
        *there = item;
        return Ok(());
    }
    if place >= LONGEST {
        return Err(ExprEvaluationError::NumericOverflow);
    }
    items.resize(place, filling);
    items.push(item);
    Ok(())
}

/// What `function` makes of `array` and the `others` that it is given, where nothing else holds the
/// array: [`PostgresFunction::Appended`], [`PostgresFunction::Catenated`],
/// [`PostgresFunction::Assigned`] and [`PostgresFunction::RangeAssigned`] change it where it is, and
/// take no longer for a long one.
///
/// # Errors
///
/// [`ExprEvaluationError::InvalidValue`] of any other function and where
/// [`eval_postgres_function`] gives it, and [`ExprEvaluationError::NumericOverflow`] of a place
/// that no array has.
pub fn remade(
    function: PostgresFunction,
    array: Value,
    others: &[Value],
) -> Result<Value, ExprEvaluationError> {
    match (function, others) {
        (PostgresFunction::Appended, [entry]) => {
            array::followed(array, std::slice::from_ref(entry))
        }
        (PostgresFunction::Catenated, [other]) => array::joined(array, other),
        (PostgresFunction::Assigned, [place, value]) => array::assigned(array, place, value),
        (PostgresFunction::RangeAssigned, [first, last, values]) => {
            array::range_assigned(array, [first, last], values)
        }
        _ => Err(INVALID),
    }
}

/// What `function` makes of `arguments`.
///
/// # Errors
///
/// [`ExprEvaluationError::InvalidValue`] where there are too few or too many arguments, or one is
/// of a kind that the function does not take, [`ExprEvaluationError::MoreThanOne`] of
/// [`PostgresFunction::Only`], [`ExprEvaluationError::Repeated`] of
/// [`PostgresFunction::Unrepeated`], [`ExprEvaluationError::IncomparableValues`] of the greatest of values
/// that do not compare, and [`ExprEvaluationError::NumericOverflow`] of a series or a text that is
/// too long and of a number that has too many digits.
pub fn eval_postgres_function(
    function: PostgresFunction,
    arguments: &[Value],
) -> Result<Value, ExprEvaluationError> {
    if let Some(made) = of_null(function, arguments) {
        return made;
    }
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    match (function, arguments) {
        (PostgresFunction::Element, [Value::List(all), place]) => {
            let place = integer(place).ok_or(INVALID)?;
            let place = usize::try_from(place).ok();
            let place = place.and_then(|place| place.checked_sub(1));
            Ok(place
                .and_then(|place| all.get(place))
                .cloned()
                .unwrap_or(Value::Null))
        }
        (PostgresFunction::ArrayLength | PostgresFunction::ArrayUpper, [Value::List(all), of]) => {
            let length = within(all, of)?.map(|length| i32::try_from(length).map(Value::Int32));
            let length = length.transpose();
            Ok(length
                .map_err(|_| ExprEvaluationError::NumericOverflow)?
                .unwrap_or(Value::Null))
        }
        (PostgresFunction::ArrayLower, [Value::List(all), of]) => {
            Ok(within(all, of)?.map_or(Value::Null, |_| Value::Int32(1)))
        }
        (PostgresFunction::Subscripts, [Value::List(all), of]) => {
            let length = within(all, of)?.unwrap_or(0);
            Ok(Value::List(
                (1_i32..).take(length).map(Value::Int32).collect(),
            ))
        }
        (PostgresFunction::ArrayToString, [Value::List(all), Value::Text(between)]) => {
            joined(all, between, None).map(Value::Text)
        }
        (
            PostgresFunction::ArrayToString,
            [
                Value::List(all),
                Value::Text(between),
                Value::Text(for_null),
            ],
        ) => joined(all, between, Some(for_null)).map(Value::Text),
        (PostgresFunction::Joined, [Value::List(all), Value::Text(between)]) => {
            if all.iter().all(|one| *one == Value::Null) {
                return Ok(Value::Null);
            }
            joined(all, between, None).map(Value::Text)
        }
        (PostgresFunction::Series, [first, last]) => series(first, last, 1),
        (PostgresFunction::Series, [first, last, Value::Duration(months, nanos)]) => {
            when::series(first, last, (*months, *nanos), LONGEST)
        }
        (PostgresFunction::Series, [first, last, step]) => {
            series(first, last, integer(step).ok_or(INVALID)?)
        }
        (PostgresFunction::Only, [Value::List(all)]) => match all.as_slice() {
            [] => Ok(Value::Null),
            [one] => Ok(one.clone()),
            _ => Err(ExprEvaluationError::MoreThanOne),
        },
        (PostgresFunction::Unrepeated, [Value::List(all)]) => array::unrepeated(all),
        (PostgresFunction::Gathered, [Value::List(all)]) => gathered(all),
        (
            PostgresFunction::Matches | PostgresFunction::MatchesAnyCase,
            [Value::Text(text), Value::Text(pattern)],
        ) => {
            let case = if function == PostgresFunction::Matches {
                Case::Sensitive
            } else {
                Case::Insensitive
            };
            pattern::matches(text, pattern, case).map(Value::Bool)
        }
        (PostgresFunction::Unescaped, [Value::Text(text)]) => leaph_gql::spelling::unescape(text)
            .map(Value::Text)
            .ok_or(INVALID),
        (PostgresFunction::QuoteIdent, [Value::Text(name)]) => Ok(Value::Text(quoted_name(name))),
        (PostgresFunction::BitAnd, [one, other]) => bits(one, other, |one, other| one & other),
        (PostgresFunction::BitOr, [one, other]) => bits(one, other, |one, other| one | other),
        (PostgresFunction::Quotient, [left, right]) => eval_quotient_expr(left, right),
        (function, arguments) => {
            let mut families = FAMILIES.iter();
            let made = families.find_map(|made| made(function, arguments));
            made.unwrap_or_else(|| of_one(function, arguments))
        }
    }
}

/// What a family of functions makes of its arguments, none of which is NULL, if the function is
/// one of its own.
type Family = fn(PostgresFunction, &[Value]) -> Option<Result<Value, ExprEvaluationError>>;

const FAMILIES: &[Family] = &[
    math::made,
    bytes::made,
    pattern::made,
    when::made,
    array::made,
    ordered::made,
    label::made,
    network::made,
    search::made,
    vector::made,
];

/// What `function`, which takes a NULL for more than that nothing is known, makes of `arguments`.
fn of_null(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    Some(match (function, arguments) {
        (
            PostgresFunction::ArrayToString,
            [Value::List(all), Value::Text(between), Value::Null],
        ) => joined(all, between, None).map(Value::Text),
        (PostgresFunction::Split, [Value::Text(text), Value::Null, null @ ..]) => {
            Ok(text::split(text, None, null.first().and_then(letters)))
        }
        (PostgresFunction::Split, [Value::Text(text), Value::Text(between), Value::Null]) => {
            Ok(text::split(text, Some(between), None))
        }
        (PostgresFunction::Raised, [state, message, detail, hint]) => {
            Err(Raised::of([state, message, detail, hint])
                .map_or(INVALID, |why| ExprEvaluationError::Raised(Box::new(why))))
        }
        (PostgresFunction::Attempt, [value]) => Ok(attempted(Ok(value.clone()))),
        (PostgresFunction::Present, [value, _]) => domain::present(value),
        (PostgresFunction::Keeping, [value, _, _, Value::List(kept)]) => {
            domain::keeping(value, kept)
        }
        (PostgresFunction::Zipped, arrays) => zipped(arrays),
        (
            function @ (PostgresFunction::Appended
            | PostgresFunction::Catenated
            | PostgresFunction::Assigned
            | PostgresFunction::RangeAssigned),
            [array, others @ ..],
        ) => remade(function, array.clone(), others),
        (PostgresFunction::Prepended, [entry, array]) => array::after(entry, array),
        (
            function @ (PostgresFunction::Without
            | PostgresFunction::PlaceOf
            | PostgresFunction::PlacesOf),
            [array, sought],
        ) => array::searched(function, array, sought),
        (PostgresFunction::EntryReplaced, [array, sought, by]) => {
            array::replaced(array, sought, by)
        }
        (PostgresFunction::Format, [Value::Text(template), values @ ..]) => {
            text::format(template, values).map(Value::Text)
        }
        // Unlike what it fills an array with, its lengths are no NULL.
        (PostgresFunction::Filled, [value, Value::List(lengths)]) => array::filled(value, lengths),
        (PostgresFunction::NullCount, values) => array::null_count(values),
        (PostgresFunction::ValueCount, values) => array::value_count(values),
        (PostgresFunction::Overlaps, [start, end, other, last]) => {
            when::overlaps([start, end], [other, last])
        }
        (PostgresFunction::Distinct, [one, other]) => {
            array::is_distinct(one, other).map(Value::Bool)
        }
        (PostgresFunction::QuoteNullable, [Value::Null]) => Ok(Value::Text("NULL".to_owned())),
        (PostgresFunction::Greatest, values) => number::extreme(values, Ordering::Greater),
        (PostgresFunction::Least, values) => number::extreme(values, Ordering::Less),
        (PostgresFunction::Concat, values) => text::concat(values, ""),
        (PostgresFunction::ConcatBetween, [Value::Text(between), values @ ..]) => {
            text::concat(values, between)
        }
        (PostgresFunction::Record, values) => text::record(values),
        _ => return None,
    })
}

/// What `function` makes of a number, a time or a text, and of what says how. None is NULL.
fn of_one(function: PostgresFunction, arguments: &[Value]) -> Result<Value, ExprEvaluationError> {
    match (function, arguments) {
        (PostgresFunction::Round, [number]) => number::whole(number, Cut::Rounded),
        (PostgresFunction::Truncate, [number]) => number::whole(number, Cut::Dropped),
        (PostgresFunction::Round, [number, places]) => {
            number::to_places(number, places, Cut::Rounded)
        }
        (PostgresFunction::Truncate, [number, places]) => {
            number::to_places(number, places, Cut::Dropped)
        }
        (PostgresFunction::Nearest, [value]) => number::nearest(value),
        (PostgresFunction::Power, [number, exponent]) => number::power(number, exponent),
        (PostgresFunction::Sign, [number]) => number::sign(number),
        (PostgresFunction::Ordered, [Value::List(all), rest @ ..]) => array::sorted(all, rest),
        (PostgresFunction::Backward, [Value::List(all)]) => {
            Ok(Value::List(all.iter().rev().cloned().collect()))
        }
        (PostgresFunction::Checksum, [Value::Bytes(bytes)]) => {
            Ok(Value::Int64(i64::from(hash::ETHERNET.sum(bytes))))
        }
        (PostgresFunction::ChecksumCastagnoli, [Value::Bytes(bytes)]) => {
            Ok(Value::Int64(i64::from(hash::CASTAGNOLI.sum(bytes))))
        }
        (PostgresFunction::Hash, [Value::Text(text)]) => {
            let hash = hash::text(text.as_bytes(), 0);
            Ok(Value::Int32(hash::lower(hash).cast_signed()))
        }
        (PostgresFunction::LongHash, [Value::Text(text), seed]) => {
            let seed = integer(seed).ok_or(INVALID)?.cast_unsigned();
            let hash = hash::text(text.as_bytes(), seed);
            Ok(Value::Int64(hash.cast_signed()))
        }
        (PostgresFunction::BeginningOf, [Value::Text(field), when]) => {
            with_field((field, when), Unknown::Unit, |field| {
                when::beginning(field, when)
            })
        }
        (PostgresFunction::BeginningOf, [Value::Text(field), when, zone]) => {
            let zone = Zone::of(zone)?;
            with_field((field, when), Unknown::Unit, |field| {
                zone.beginning(field, when)
            })
        }
        (PostgresFunction::InZone, [zone, when]) => Zone::of(zone)?.converted(when),
        (PostgresFunction::PartOf, [Value::Text(field), when]) => {
            with_field((field, when), Unknown::Unsupported, |field| {
                when::part(field, when)
            })
        }
        (PostgresFunction::Extract, [Value::Text(field), when]) => {
            with_field((field, when), Unknown::Unsupported, |field| {
                when::extract(field, when)
            })
        }
        (PostgresFunction::Written, [value]) => text::cast(value, 0).map(Value::Text),
        (PostgresFunction::Written, [value, digits]) => {
            text::cast(value, integer(digits).ok_or(INVALID)?).map(Value::Text)
        }
        (PostgresFunction::Flattened, [Value::List(all)]) => Ok(array::flattened(all)),
        (PostgresFunction::Cardinality, [Value::List(all)]) => array::cardinality(all),
        (PostgresFunction::Shaped, [value, Value::Text(template)]) => if value.is_numeric() {
            template::number::written(value, template)
        } else {
            template::written(value, template)
        }
        .map(Value::Text),
        (PostgresFunction::DateOf, [year, month, day]) => when::date([year, month, day]),
        (PostgresFunction::MomentOf, [year, month, day, hour, minute, second]) => {
            when::moment([year, month, day], [hour, minute], second)
        }
        (PostgresFunction::TimeOf, [hour, minute, second]) => {
            when::time([hour, minute], second).map(Value::LocalTime)
        }
        (PostgresFunction::IsFinite, [when]) => when::is_finite(when),
        (PostgresFunction::PlaceCount, [number]) => number::place_count(number),
        (PostgresFunction::Unpadded, [number]) if number.is_numeric() => {
            cast_to_decimal(number).map(Value::Decimal)
        }
        (PostgresFunction::MomentRead, [seconds]) => when::since_1970(seconds),
        (PostgresFunction::Age, [end, start]) => when::age(end, start),
        (PostgresFunction::QuoteLiteral | PostgresFunction::QuoteNullable, [value]) => {
            text::cast(value, 0).map(|value| Value::Text(text::literal(&value)))
        }
        (PostgresFunction::Hexadecimal, [number]) => text::hexadecimal(number).map(Value::Text),
        (PostgresFunction::Letter, [number]) => text::letter(number).map(Value::Text),
        (function, [Value::Text(text), rest @ ..]) => of_text(function, text, rest),
        _ => Err(INVALID),
    }
}

/// The text that `value` is.
fn letters(value: &Value) -> Option<&str> {
    match value {
        Value::Text(text) => Some(text),
        _ => None,
    }
}

/// What `function` makes of `text` and `rest`, none of which is NULL.
fn of_text(
    function: PostgresFunction,
    text: &str,
    rest: &[Value],
) -> Result<Value, ExprEvaluationError> {
    let made = match (function, rest) {
        (PostgresFunction::Position, [Value::Text(part)]) => return text::position(text, part),
        (PostgresFunction::LetterNumber, []) => return text::letter_number(text),
        (PostgresFunction::StartsWith, [Value::Text(prefix)]) => {
            return Ok(Value::Bool(text.starts_with(prefix)));
        }
        (PostgresFunction::Split, [Value::Text(between), null @ ..]) => {
            return Ok(text::split(
                text,
                Some(between),
                null.first().and_then(letters),
            ));
        }
        (PostgresFunction::Match, [Value::Text(pattern), flags @ ..]) => {
            return pattern::parts(text, pattern, flags_of(flags)?);
        }
        (PostgresFunction::SplitByMatch, [Value::Text(pattern), flags @ ..]) => {
            return pattern::split(text, pattern, flags_of(flags)?);
        }
        (PostgresFunction::DateRead, [Value::Text(template)]) => {
            return template::read(text, template)?.date().ok_or(INVALID);
        }
        (PostgresFunction::MomentRead, [Value::Text(template)]) => {
            return template::read(text, template)?.zoned().ok_or(INVALID);
        }
        (PostgresFunction::NumberRead, [Value::Text(template)]) => {
            return template::number::read(text, template).map(Value::Decimal);
        }
        (PostgresFunction::Digest, []) => bytes::hexadecimal(&digest::md5(text.as_bytes())),
        (PostgresFunction::Overlaid, [Value::Text(by), first, count @ ..]) => {
            let count = count.first().map(|count| integer(count).ok_or(INVALID));
            text::overlaid(text, by, integer(first).ok_or(INVALID)?, count.transpose()?)?
        }
        (PostgresFunction::Substring, [Value::Text(pattern)]) => {
            let found = pattern::found(text, pattern)?;
            return Ok(found.map_or(Value::Null, Value::Text));
        }
        (PostgresFunction::Substring, [first]) => {
            text::substring(text, integer(first).ok_or(INVALID)?, None)?
        }
        (PostgresFunction::Substring, [first, count]) => {
            let count = integer(count).ok_or(INVALID)?;
            text::substring(text, integer(first).ok_or(INVALID)?, Some(count))?
        }
        (PostgresFunction::Left, [count]) => text::left(text, integer(count).ok_or(INVALID)?),
        (PostgresFunction::Right, [count]) => text::right(text, integer(count).ok_or(INVALID)?),
        (PostgresFunction::Repeat, [count]) => text::repeat(text, integer(count).ok_or(INVALID)?)?,
        (PostgresFunction::Reverse, []) => text.chars().rev().collect(),
        (PostgresFunction::Capitals, []) => text::capitals(text),
        (PostgresFunction::Replace, [Value::Text(from), Value::Text(to)]) => {
            text::replace(text, from, to)?
        }
        (PostgresFunction::Translate, [Value::Text(letters), Value::Text(others)]) => {
            text::translate(text, letters, others)
        }
        (PostgresFunction::SplitPart, [Value::Text(between), place]) => {
            text::split_part(text, between, integer(place).ok_or(INVALID)?)?
        }
        (PostgresFunction::ReplaceMatch, [Value::Text(pattern), Value::Text(by)]) => {
            pattern::replaced(text, pattern, by, "")?
        }
        (
            PostgresFunction::ReplaceMatch,
            [Value::Text(pattern), Value::Text(by), Value::Text(flags)],
        ) => pattern::replaced(text, pattern, by, flags)?,
        (PostgresFunction::PadLeft, rest) => {
            let (padding, text) = padded(text, rest)?;
            padding + text
        }
        (PostgresFunction::PadRight, rest) => {
            let (padding, text) = padded(text, rest)?;
            text.to_owned() + &padding
        }
        _ => return Err(INVALID),
    };
    Ok(Value::Text(made))
}

/// The flags of a regular expression that `rest` may be.
fn flags_of(rest: &[Value]) -> Result<&str, ExprEvaluationError> {
    match rest {
        [] => Ok(""),
        [Value::Text(flags)] => Ok(flags),
        _ => Err(INVALID),
    }
}

/// What `text` lacks for the length that `rest` begins with, and what there is of it.
fn padded<'a>(text: &'a str, rest: &[Value]) -> Result<(String, &'a str), ExprEvaluationError> {
    let (length, fill) = match rest {
        [length] => (length, " "),
        [length, Value::Text(fill)] => (length, fill.as_str()),
        _ => return Err(INVALID),
    };
    text::padding(text, integer(length).ok_or(INVALID)?, fill)
}

/// The entries of the arrays that `all` has, one after the other; NULL for none.
fn gathered(all: &[Value]) -> Result<Value, ExprEvaluationError> {
    if all.is_empty() {
        return Ok(Value::Null);
    }
    let mut entries = Vec::with_capacity(all.len());
    for one in all {
        let Value::List(one) = one else {
            return Err(INVALID);
        };
        entries.extend(one.iter().cloned());
    }
    Ok(Value::List(entries))
}

/// The entries of no array.
const NONE: &[Value] = &[];

/// `arrays` side by side, as long as the longest.
fn zipped(arrays: &[Value]) -> Result<Value, ExprEvaluationError> {
    let entries = arrays.iter().map(|array| match array {
        Value::List(entries) => Ok(entries.as_slice()),
        Value::Null => Ok(NONE),
        _ => Err(INVALID),
    });
    let entries = entries.collect::<Result<Vec<_>, _>>()?;
    let longest = entries.iter().map(|entries| entries.len()).max();
    let row = |place: usize| {
        let row = entries.iter().map(|entries| entries.get(place).cloned());
        Value::List(row.map(|entry| entry.unwrap_or(Value::Null)).collect())
    };
    Ok(Value::List((0..longest.unwrap_or(0)).map(row).collect()))
}

/// How many entries `all` has in the dimension `of`, if it has that one. An array of nothing has
/// none.
fn within(all: &[Value], of: &Value) -> Result<Option<usize>, ExprEvaluationError> {
    let mut entries = all;
    for _ in 1..integer(of).ok_or(INVALID)? {
        let Some(Value::List(inner)) = entries.first() else {
            return Ok(None);
        };
        entries = inner;
    }
    let is_dimension = integer(of).is_some_and(|of| of > 0) && !entries.is_empty();
    Ok(is_dimension.then_some(entries.len()))
}

/// The texts of `all` with `between` between each two, `for_null` in the place of a null or else
/// without the nulls.
fn joined(
    all: &[Value],
    between: &str,
    for_null: Option<&String>,
) -> Result<String, ExprEvaluationError> {
    let mut texts = Vec::with_capacity(all.len());
    for one in all {
        match one {
            Value::Null => texts.extend(for_null.cloned()),
            Value::List(inner) => texts.push(joined(inner, between, for_null)?),
            one => texts.push(text::written(one)?),
        }
    }
    Ok(texts.join(between))
}

/// The integers from `first` to `last`, `step` apart.
fn series(first: &Value, last: &Value, step: i64) -> Result<Value, ExprEvaluationError> {
    let mut next = Some(integer(first).ok_or(INVALID)?);
    let last = integer(last).ok_or(INVALID)?;
    if step == 0 {
        return Err(INVALID);
    }
    let mut all = Vec::new();
    while let Some(one) = next.filter(|one| if step > 0 { *one <= last } else { *one >= last }) {
        if all.len() == LONGEST {
            return Err(ExprEvaluationError::NumericOverflow);
        }
        all.push(Value::Int64(one));
        next = one.checked_add(step);
    }
    Ok(Value::List(all))
}

/// `both` of the bits of two integers.
fn bits(
    one: &Value,
    other: &Value,
    both: impl Fn(i64, i64) -> i64,
) -> Result<Value, ExprEvaluationError> {
    let one = integer(one).ok_or(INVALID)?;
    let other = integer(other).ok_or(INVALID)?;
    Ok(Value::Int64(both(one, other)))
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    use super::{LONGEST, eval_postgres_function};
    use crate::scalar::ExprEvaluationError;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
    }

    fn give(function: PostgresFunction, arguments: &[Value]) -> Value {
        eval_postgres_function(function, arguments).expect("a value")
    }

    fn refuse(function: PostgresFunction, arguments: &[Value]) -> ExprEvaluationError {
        eval_postgres_function(function, arguments).expect_err("no value")
    }

    #[test]
    fn what_is_raised_is_no_value() {
        let raise = |said: [Value; 4]| refuse(PostgresFunction::Raised, &said);
        let all = [text("22012"), text("bad"), text("more"), text("do")];
        let ExprEvaluationError::Raised(why) = raise(all) else {
            panic!("something else is wrong");
        };
        assert_eq!((why.state(), why.to_string().as_str()), ("22012", "bad"));
        assert_eq!((why.detail(), why.hint()), (Some("more"), Some("do")));
        let bare = raise([text("P0001"), Value::Null, Value::Null, Value::Null]);
        assert_eq!(bare.to_string(), "");
        let ExprEvaluationError::Raised(why) = bare else {
            panic!("something else is wrong");
        };
        assert_eq!((why.detail(), why.hint()), (None, None));
        let none = raise([Value::Null, text("x"), Value::Null, Value::Null]);
        assert!(!matches!(none, ExprEvaluationError::Raised(_)), "{none:?}");
    }

    #[test]
    fn an_element_is_found_by_its_place_from_one() {
        let at = |place| {
            give(
                PostgresFunction::Element,
                &[list(&[7, 8]), Value::Int32(place)],
            )
        };
        assert_eq!([at(1), at(2)], [Value::Int64(7), Value::Int64(8)]);
        assert_eq!(
            [at(0), at(3), at(-1)],
            [Value::Null, Value::Null, Value::Null]
        );
        let refused = refuse(PostgresFunction::Element, &[text("a"), Value::Int32(1)]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);
    }

    #[test]
    fn an_array_has_as_many_places_as_entries_in_each_dimension() {
        let nested = Value::List(vec![list(&[1, 2, 3]), list(&[4, 5, 6])]);
        let of = |function, array: &Value, dimension| {
            give(function, &[array.clone(), Value::Int32(dimension)])
        };
        for function in [PostgresFunction::ArrayLength, PostgresFunction::ArrayUpper] {
            assert_eq!(of(function, &nested, 1), Value::Int32(2));
            assert_eq!(of(function, &nested, 2), Value::Int32(3));
            assert_eq!(of(function, &nested, 3), Value::Null);
            assert_eq!(of(function, &nested, 0), Value::Null);
            assert_eq!(of(function, &list(&[]), 1), Value::Null);
        }
        assert_eq!(
            of(PostgresFunction::ArrayLower, &nested, 2),
            Value::Int32(1)
        );
        assert_eq!(of(PostgresFunction::ArrayLower, &list(&[]), 1), Value::Null);
        let places = Value::List(vec![Value::Int32(1), Value::Int32(2)]);
        assert_eq!(of(PostgresFunction::Subscripts, &nested, 1), places);
        assert_eq!(of(PostgresFunction::Subscripts, &list(&[]), 1), list(&[]));
    }

    #[test]
    fn texts_are_joined_with_another_between_them() {
        let some = Value::List(vec![text("a"), Value::Null, Value::Int32(2)]);
        let nulls = Value::List(vec![Value::Null]);
        let join = |function, array: &Value, more: &[Value]| {
            let mut arguments = vec![array.clone(), text(", ")];
            arguments.extend_from_slice(more);
            give(function, &arguments)
        };
        let whole = PostgresFunction::ArrayToString;
        assert_eq!(join(whole, &some, &[]), text("a, 2"));
        assert_eq!(join(whole, &some, &[text("-")]), text("a, -, 2"));
        assert_eq!(join(whole, &some, &[Value::Null]), text("a, 2"));
        assert_eq!(join(whole, &nulls, &[]), text(""));
        let nested = Value::List(vec![list(&[1, 2]), list(&[3])]);
        assert_eq!(join(whole, &nested, &[]), text("1, 2, 3"));
        assert_eq!(join(PostgresFunction::Joined, &some, &[]), text("a, 2"));
        assert_eq!(join(PostgresFunction::Joined, &nulls, &[]), Value::Null);
    }

    #[test]
    fn arrays_are_put_one_after_the_other_or_side_by_side() {
        let one = |value| Value::List(vec![value]);
        let gather = |all| give(PostgresFunction::Gathered, &[Value::List(all)]);
        let all = gather(vec![one(Value::Int64(1)), one(Value::Null), list(&[2, 3])]);
        let three = [
            Value::Int64(1),
            Value::Null,
            Value::Int64(2),
            Value::Int64(3),
        ];
        assert_eq!(all, Value::List(three.to_vec()));
        assert_eq!(gather(Vec::new()), Value::Null);
        let refused = refuse(PostgresFunction::Gathered, &[list(&[1])]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);

        let zip = |arrays: &[Value]| give(PostgresFunction::Zipped, arrays);
        let rows = vec![
            Value::List(vec![Value::Int64(1), text("a"), Value::Null]),
            Value::List(vec![Value::Int64(2), Value::Null, Value::Null]),
        ];
        let arrays = [list(&[1, 2]), one(text("a")), Value::Null];
        assert_eq!(zip(&arrays), Value::List(rows));
        assert_eq!(zip(&[]), list(&[]));
        let refused = refuse(PostgresFunction::Zipped, &[text("a")]);
        assert_eq!(refused, ExprEvaluationError::InvalidValue);
    }

    #[test]
    fn a_series_goes_from_the_first_to_the_last() {
        let series = |all: &[i64]| {
            let all: Vec<_> = all.iter().copied().map(Value::Int64).collect();
            eval_postgres_function(PostgresFunction::Series, &all)
        };
        assert_eq!(series(&[1, 3]), Ok(list(&[1, 2, 3])));
        assert_eq!(series(&[3, 1]), Ok(list(&[])));
        assert_eq!(series(&[1, 6, 2]), Ok(list(&[1, 3, 5])));
        assert_eq!(series(&[3, 1, -1]), Ok(list(&[3, 2, 1])));
        let last = [i64::MAX - 1, i64::MAX];
        assert_eq!(series(&last), Ok(list(&last)));
        assert_eq!(series(&[1, 2, 0]), Err(ExprEvaluationError::InvalidValue));
        let longest = i64::try_from(LONGEST).expect("a length");
        assert!(series(&[1, longest]).is_ok());
        assert_eq!(
            series(&[0, longest]),
            Err(ExprEvaluationError::NumericOverflow)
        );
    }

    #[test]
    fn the_only_one_is_a_value() {
        let only = PostgresFunction::Only;
        assert_eq!(give(only, &[list(&[])]), Value::Null);
        assert_eq!(give(only, &[list(&[4])]), Value::Int64(4));
        assert_eq!(
            refuse(only, &[list(&[4, 4])]),
            ExprEvaluationError::MoreThanOne
        );
    }

    #[test]
    fn what_is_there_twice_is_refused() {
        let unrepeated = PostgresFunction::Unrepeated;
        assert_eq!(give(unrepeated, &[list(&[])]), Value::Int32(0));
        assert_eq!(give(unrepeated, &[list(&[4, 5])]), Value::Int32(2));
        assert_eq!(
            refuse(unrepeated, &[list(&[4, 5, 4])]),
            ExprEvaluationError::Repeated
        );
    }

    #[test]
    fn a_pattern_is_found_in_a_text() {
        let found = |function, of: &str, pattern: &str| {
            eval_postgres_function(function, &[text(of), text(pattern)])
        };
        let (own, any) = (PostgresFunction::Matches, PostgresFunction::MatchesAnyCase);
        for (function, of, pattern, is) in [
            (own, "pg_toast", "^pg_toast", true),
            (own, "a pg_toast", "^pg_toast", false),
            (own, "note", "^(note)$", true),
            (own, "NOTE", "^(note)$", false),
            (any, "NOTE", "^(note)$", true),
            (own, "NOTE", "^(note)$", false),
        ] {
            assert_eq!(
                found(function, of, pattern),
                Ok(Value::Bool(is)),
                "{of} {pattern}"
            );
        }
        let refused = crate::wrong::said(found(own, "a", "("));
        assert!(refused.starts_with("invalid regular expression: "));
        assert_eq!(give(own, &[Value::Null, text("a")]), Value::Null);
    }

    #[test]
    fn a_name_is_quoted_where_it_must_be() {
        for (name, whole) in [
            ("note", "note"),
            ("_n1", "_n1"),
            ("1n", "\"1n\""),
            ("Note", "\"Note\""),
            ("a b", "\"a b\""),
            ("a\"b", "\"a\"\"b\""),
            ("select", "\"select\""),
            ("coalesce", "\"coalesce\""),
            ("day", "day"),
            ("", "\"\""),
        ] {
            assert_eq!(
                give(PostgresFunction::QuoteIdent, &[text(name)]),
                text(whole)
            );
        }
    }

    #[test]
    fn integers_divide_towards_zero_and_others_do_not() {
        let quotient = |left, right| give(PostgresFunction::Quotient, &[left, right]);
        assert_eq!(quotient(Value::Int64(5), Value::Int64(2)), Value::Int64(2));
        assert_eq!(
            quotient(Value::Int32(-5), Value::Int32(2)),
            Value::Int32(-2)
        );
        assert_eq!(
            quotient(Value::Float64(5.0), Value::Int64(2)),
            Value::Float64(2.5)
        );
        assert_eq!(quotient(Value::Int64(5), Value::Null), Value::Null);
        assert_eq!(
            refuse(
                PostgresFunction::Quotient,
                &[Value::Int64(5), Value::Int64(0)]
            ),
            ExprEvaluationError::DivisionByZero
        );
        assert_eq!(
            refuse(PostgresFunction::Quotient, &[text("a"), Value::Int64(3)]).to_string(),
            "operator does not exist: text / bigint"
        );
    }

    #[test]
    fn bits_are_of_both_or_either() {
        let both = [Value::Int16(6), Value::Int64(3)];
        assert_eq!(give(PostgresFunction::BitAnd, &both), Value::Int64(2));
        assert_eq!(give(PostgresFunction::BitOr, &both), Value::Int64(7));
        assert_eq!(
            refuse(PostgresFunction::BitAnd, &[text("a"), Value::Int64(3)]),
            ExprEvaluationError::InvalidValue
        );
    }
}
