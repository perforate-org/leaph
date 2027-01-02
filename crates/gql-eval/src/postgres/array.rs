//! Arrays made of others, and what they have in them. The places are counted from 1.

use std::collections::HashSet;

use leaph_gql::Value;
use leaph_gql::ast::{NullOrder, SortDirection};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::value::group_key::GroupKey;

use super::{INVALID, LONGEST, put_at};
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, compare_property_values};
use crate::sort_order::{SortKey, try_sort_by};
use crate::wrong::Undefined;

/// The entries of an array, of which a NULL has none.
fn entries(array: &Value) -> Result<&[Value], ExprEvaluationError> {
    match array {
        Value::List(entries) => Ok(entries),
        Value::Null => Ok(&[]),
        _ => Err(INVALID),
    }
}

/// The same of one that nothing else holds.
fn owned(array: Value) -> Result<Vec<Value>, ExprEvaluationError> {
    match array {
        Value::List(entries) => Ok(entries),
        Value::Null => Ok(Vec::new()),
        _ => Err(INVALID),
    }
}

/// The index that `place` is in an array, whose first is 1.
fn index(place: &Value) -> Result<usize, ExprEvaluationError> {
    let index = whole(place)?.checked_sub(1);
    index
        .and_then(|index| usize::try_from(index).ok())
        .ok_or(Undefined::FirstPlace.error())
}

/// The number that `place` is, which is to be changed.
fn whole(place: &Value) -> Result<i64, ExprEvaluationError> {
    if *place == Value::Null {
        return Err(Undefined::NullPlace.error());
    }
    integer(place).ok_or(INVALID)
}

/// `array` with `value` at `place`.
pub(super) fn assigned(
    array: Value,
    place: &Value,
    value: &Value,
) -> Result<Value, ExprEvaluationError> {
    with(array, index(place)?, std::slice::from_ref(value))
}

/// `array` with `values` from the first of the two places to the last.
pub(super) fn range_assigned(
    array: Value,
    [first, last]: [&Value; 2],
    values: &Value,
) -> Result<Value, ExprEvaluationError> {
    if *values == Value::Null {
        return Ok(array);
    }
    let first = index(first)?;
    let last = whole(last)?;
    let end = if last == i64::from(i32::MAX) {
        let length = Some(entries(&array)?.len()).filter(|length| *length > 0);
        length.ok_or(Undefined::OpenPlaces.error())?
    } else {
        // Below zero it is before the first, wherever that is.
        usize::try_from(last).unwrap_or_default()
    };
    let count = end.checked_sub(first).filter(|count| *count > 0);
    let count = count.ok_or(Undefined::ReversedPlaces.error())?;
    let values = entries(values)?.get(..count);
    with(array, first, values.ok_or(Undefined::TooFewValues.error())?)
}

/// `array` with `values` from the one at `index` on.
fn with(array: Value, index: usize, values: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut all = owned(array)?;
    if index > 0 && all.is_empty() {
        return Err(Undefined::FirstPlace.error());
    }
    if lengths(&all).count() > 1 {
        return Err(Undefined::TooFewPlaces.error());
    }
    for (index, value) in (index..).zip(values) {
        put_at(&mut all, index, value.clone(), Value::Null)?;
    }
    Ok(Value::List(all))
}

/// `array` with `more` after it.
pub(super) fn followed(array: Value, more: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut all = owned(array)?;
    all.extend_from_slice(more);
    Ok(Value::List(all))
}

/// `entry` and `array` after it.
pub(super) fn after(entry: &Value, array: &Value) -> Result<Value, ExprEvaluationError> {
    let first = std::slice::from_ref(entry);
    Ok(Value::List([first, entries(array)?].concat()))
}

/// The entries of `one` and of `other`, or one of them as an entry of the other where that has a
/// dimension more; NULL of two that are.
pub(super) fn joined(one: Value, other: &Value) -> Result<Value, ExprEvaluationError> {
    if [&one, other] == [&Value::Null; 2] {
        return Ok(Value::Null);
    }
    let depths = [&one, other].map(|array| Ok(lengths(entries(array)?).count()));
    match depths {
        [Err(refused), _] | [_, Err(refused)] => Err(refused),
        // One that has nothing has no dimensions.
        [Ok(0), _] | [_, Ok(0)] => followed(one, entries(other)?),
        [Ok(depth), Ok(more)] if depth == more => followed(one, entries(other)?),
        [Ok(depth), Ok(more)] if depth.checked_sub(more) == Some(1) => {
            followed(one, std::slice::from_ref(other))
        }
        [Ok(depth), Ok(more)] if more.checked_sub(depth) == Some(1) => after(&one, other),
        [Ok(_), Ok(_)] => Err(INVALID),
    }
}

/// The entries of `all` in each of its dimensions, as an array of one.
pub(super) fn flattened(all: &[Value]) -> Value {
    Value::List(flat(all).cloned().collect())
}

/// How many entries there are, of which no two may be alike.
pub(super) fn unrepeated(all: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut seen = HashSet::with_capacity(all.len());
    if all
        .iter()
        .all(|one| seen.insert(GroupKey::new(one.clone())))
    {
        cardinality(all)
    } else {
        Err(ExprEvaluationError::Repeated)
    }
}

/// How many entries there are, or those of the arrays that are its entries.
pub(super) fn cardinality(all: &[Value]) -> Result<Value, ExprEvaluationError> {
    let count = i32::try_from(count(all)).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(count))
}

fn count(all: &[Value]) -> usize {
    let counts = all.iter().map(|entry| match entry {
        Value::List(inner) => count(inner),
        _ => 1,
    });
    counts.sum()
}

/// Whether two entries are the same, of which a NULL is that of another.
fn is_same(one: &Value, other: &Value) -> bool {
    one == other || compare_property_values(one, other).is_some_and(std::cmp::Ordering::is_eq)
}

/// Whether `one` is not the same as `other`, as a NULL is not as any that is none.
pub(super) fn is_distinct(one: &Value, other: &Value) -> Result<bool, ExprEvaluationError> {
    if one == other {
        return Ok(false);
    }
    if [one, other].contains(&&Value::Null) {
        return Ok(true);
    }
    let order = compare_property_values(one, other);
    let order = order.ok_or(ExprEvaluationError::IncomparableValues)?;
    Ok(order.is_ne())
}

/// What `function`, which looks for `sought`, makes of an array.
pub(super) fn searched(
    function: PostgresFunction,
    array: &Value,
    sought: &Value,
) -> Result<Value, ExprEvaluationError> {
    if *array == Value::Null {
        return Ok(Value::Null);
    }
    let all = entries(array)?;
    if lengths(all).count() > 1 {
        // An entry has no one place there, and leaves a hole.
        return Err(INVALID);
    }
    let mut places = (1_i32..)
        .zip(all)
        .filter(|(_, entry)| is_same(entry, sought))
        .map(|(place, _)| Value::Int32(place));
    match function {
        PostgresFunction::PlaceOf => Ok(places.next().unwrap_or(Value::Null)),
        PostgresFunction::PlacesOf => Ok(Value::List(places.collect())),
        PostgresFunction::Without => {
            let rest = all.iter().filter(|entry| !is_same(entry, sought));
            Ok(Value::List(rest.cloned().collect()))
        }
        _ => Err(INVALID),
    }
}

/// What `function` makes of two arrays or of a part of one, if it is one of theirs.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let both = |of: fn(&[Value], &[Value]) -> bool| match arguments {
        [Value::List(one), Value::List(other)] => Ok(Value::Bool(of(one, other))),
        _ => Err(INVALID),
    };
    Some(match function {
        PostgresFunction::Overlap => both(|one, other| flat(one).any(|entry| has(other, entry))),
        PostgresFunction::Contains => both(contains),
        PostgresFunction::Contained => both(|one, other| contains(other, one)),
        PostgresFunction::Slice => match arguments {
            [Value::List(all), first, last] => slice(all, first, last),
            _ => Err(INVALID),
        },
        PostgresFunction::Dimensions => match arguments {
            [Value::List(all)] => Ok(dimensions(all)),
            _ => Err(INVALID),
        },
        PostgresFunction::DimensionCount => match arguments {
            [Value::List(all)] => dimension_count(all),
            _ => Err(INVALID),
        },
        PostgresFunction::Shortened => match arguments {
            [Value::List(all), count] => shortened(all, count),
            _ => Err(INVALID),
        },
        _ => return None,
    })
}

/// How many entries `all` has, then those of the first of the arrays that these are, and so on.
/// An array of nothing has none.
fn lengths(all: &[Value]) -> impl Iterator<Item = usize> + '_ {
    let each = std::iter::successors(Some(all), |all| match all.first() {
        Some(Value::List(inner)) => Some(inner.as_slice()),
        _ => None,
    });
    each.map(<[Value]>::len).filter(|length| *length > 0)
}

/// The first and the last place in each dimension of `all`, `[1:2][1:3]`; NULL of none.
fn dimensions(all: &[Value]) -> Value {
    let each = lengths(all).flat_map(|last| ["[1:".to_owned(), last.to_string(), "]".to_owned()]);
    let each: String = each.collect();
    if each.is_empty() {
        return Value::Null;
    }
    Value::Text(each)
}

/// How many dimensions `all` has; NULL for none.
fn dimension_count(all: &[Value]) -> Result<Value, ExprEvaluationError> {
    let count = i32::try_from(lengths(all).count());
    let count = count.map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(if count == 0 {
        Value::Null
    } else {
        Value::Int32(count)
    })
}

/// `all` without the last `count` entries.
fn shortened(all: &[Value], count: &Value) -> Result<Value, ExprEvaluationError> {
    let count = integer(count).and_then(|count| usize::try_from(count).ok());
    let kept = count.and_then(|count| all.len().checked_sub(count));
    let part = kept.and_then(|kept| all.get(..kept)).ok_or(INVALID)?;
    Ok(Value::List(part.to_vec()))
}

/// Arrays in each other with so many entries as `lengths` says, of which the innermost are
/// `value`. Nothing is in one that would have none somewhere.
pub(super) fn filled(value: &Value, lengths: &[Value]) -> Result<Value, ExprEvaluationError> {
    if lengths.contains(&Value::Null) {
        return Err(Undefined::NullLength.error());
    }
    let lengths = lengths.iter().map(|length| {
        let length = integer(length).and_then(|length| usize::try_from(length).ok());
        length.ok_or(INVALID)
    });
    let lengths = lengths.collect::<Result<Vec<_>, _>>()?;
    let count = lengths
        .iter()
        .try_fold(1_usize, |all, length| all.checked_mul(*length));
    if lengths.is_empty() || count == Some(0) {
        return Ok(Value::List(Vec::new()));
    }
    count
        .filter(|count| *count <= LONGEST)
        .ok_or(ExprEvaluationError::NumericOverflow)?;
    let inner = lengths.iter().rev().fold(value.clone(), |entry, length| {
        Value::List(vec![entry; *length])
    });
    Ok(inner)
}

/// The entries that are no array: those of `all`, or of the arrays that are its entries.
fn flat(all: &[Value]) -> Box<dyn Iterator<Item = &Value> + '_> {
    Box::new(all.iter().flat_map(|entry| match entry {
        Value::List(inner) => flat(inner),
        entry => Box::new(std::iter::once(entry)),
    }))
}

/// Whether `entry`, which is not if it is a NULL, is one of `all`.
fn has(all: &[Value], entry: &Value) -> bool {
    *entry != Value::Null && flat(all).any(|own| is_same(own, entry))
}

/// Whether each entry of `other` is one of `one`.
fn contains(one: &[Value], other: &[Value]) -> bool {
    flat(other).all(|entry| has(one, entry))
}

/// The entries of `all` from the place `first` to the place `last`.
fn slice(all: &[Value], first: &Value, last: &Value) -> Result<Value, ExprEvaluationError> {
    let place = |place: &Value| {
        let place = integer(place).ok_or(INVALID)?.max(0);
        Ok(usize::try_from(place).unwrap_or(usize::MAX))
    };
    let (first, last) = (place(first)?.saturating_sub(1), place(last)?);
    let part = all.get(first..last.min(all.len())).unwrap_or_default();
    Ok(Value::List(part.to_vec()))
}

/// How many of `values` are NULL.
pub(super) fn null_count(values: &[Value]) -> Result<Value, ExprEvaluationError> {
    counted(values, |value| *value == Value::Null)
}

/// How many of `values` are not NULL.
pub(super) fn value_count(values: &[Value]) -> Result<Value, ExprEvaluationError> {
    counted(values, |value| *value != Value::Null)
}

fn counted(
    values: &[Value],
    is_one: impl Fn(&Value) -> bool,
) -> Result<Value, ExprEvaluationError> {
    let count = values.iter().filter(|value| is_one(value)).count();
    let count = i32::try_from(count).map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(count))
}

/// `array` with `by` in the place of each `sought`.
pub(super) fn replaced(
    array: &Value,
    sought: &Value,
    by: &Value,
) -> Result<Value, ExprEvaluationError> {
    if *array == Value::Null {
        return Ok(Value::Null);
    }
    let all = entries(array)?.iter();
    let all = all.map(|entry| if is_same(entry, sought) { by } else { entry });
    Ok(Value::List(all.cloned().collect()))
}

/// `all` in order, or with the greatest first where the first of `rest` says so. The second says
/// whether `NULL` is first, as it is where the greatest is unless it says otherwise.
pub(super) fn sorted(all: &[Value], rest: &[Value]) -> Result<Value, ExprEvaluationError> {
    let (is_descending, are_nulls_first) = match rest {
        [] => (false, false),
        [Value::Bool(is_descending)] => (*is_descending, *is_descending),
        [Value::Bool(is_descending), Value::Bool(are_nulls_first)] => {
            (*is_descending, *are_nulls_first)
        }
        _ => return Err(INVALID),
    };
    let key = SortKey::new(
        is_descending.then_some(SortDirection::Desc),
        Some(if are_nulls_first {
            NullOrder::First
        } else {
            NullOrder::Last
        }),
    );
    let sorted = try_sort_by(all.to_vec(), |one, other| key.compare(one, other));
    sorted.map(Value::List).map_err(|_| INVALID)
}

#[cfg(test)]
mod tests {
    use crate::wrong::said;
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;
    use crate::wrong::Undefined;

    fn list(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
    }

    #[test]
    fn an_array_may_have_several_dimensions() {
        let square = |all: &[&[i64]]| Value::List(all.iter().copied().map(list).collect());
        let two = square(&[&[1, 2], &[3, 4]]);
        let of = |function, given: &[&Value]| {
            let given: Vec<_> = given.iter().copied().cloned().collect();
            eval_postgres_function(function, &given)
        };
        for (one, other, made) in [
            (&two, &list(&[5, 6]), square(&[&[1, 2], &[3, 4], &[5, 6]])),
            (&list(&[5, 6]), &two, square(&[&[5, 6], &[1, 2], &[3, 4]])),
            (&two, &two, square(&[&[1, 2], &[3, 4], &[1, 2], &[3, 4]])),
            (&two, &list(&[]), two.clone()),
            (&list(&[]), &two, two.clone()),
            (&two, &Value::Null, two.clone()),
        ] {
            assert_eq!(of(F::Catenated, &[one, other]), Ok(made));
        }
        let cube = Value::List(vec![two.clone()]);
        for (one, other) in [(&cube, &list(&[1])), (&list(&[1]), &cube)] {
            let refused = of(F::Catenated, &[one, other]);
            assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        }
        assert_eq!(of(F::Flattened, &[&cube]), Ok(list(&[1, 2, 3, 4])));
        assert_eq!(of(F::Flattened, &[&list(&[1, 2])]), Ok(list(&[1, 2])));
        for function in [F::PlaceOf, F::PlacesOf, F::Without] {
            let refused = of(function, &[&two, &Value::Int64(1)]);
            assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        }
    }

    #[test]
    fn arrays_are_made_of_others() {
        let (one, null) = (Value::Int64(1), Value::Null);
        for (function, given, made) in [
            (
                F::Appended,
                vec![list(&[1]), Value::Int64(2)],
                list(&[1, 2]),
            ),
            (F::Appended, vec![null.clone(), one.clone()], list(&[1])),
            (F::Backward, vec![list(&[1, 3, 2])], list(&[2, 3, 1])),
            (F::Ordered, vec![list(&[1, 3, 2])], list(&[1, 2, 3])),
            (
                F::Ordered,
                vec![
                    Value::List(vec![one.clone(), null.clone(), Value::Int64(2)]),
                    Value::Bool(true),
                ],
                Value::List(vec![null.clone(), Value::Int64(2), one.clone()]),
            ),
            (
                F::Ordered,
                vec![
                    Value::List(vec![null.clone(), one.clone(), Value::Int64(2)]),
                    Value::Bool(true),
                    Value::Bool(false),
                ],
                Value::List(vec![Value::Int64(2), one.clone(), null.clone()]),
            ),
            (
                F::Appended,
                vec![list(&[]), null.clone()],
                Value::List(vec![Value::Null]),
            ),
            (
                F::Prepended,
                vec![Value::Int64(0), list(&[1])],
                list(&[0, 1]),
            ),
            (F::Prepended, vec![one.clone(), null.clone()], list(&[1])),
            (
                F::Catenated,
                vec![list(&[1]), list(&[2, 3])],
                list(&[1, 2, 3]),
            ),
            (F::Catenated, vec![null.clone(), list(&[2])], list(&[2])),
            (F::Catenated, vec![list(&[2]), null.clone()], list(&[2])),
            (F::Catenated, vec![null.clone(), null.clone()], null.clone()),
            (F::Without, vec![list(&[1, 2, 1]), one.clone()], list(&[2])),
            (F::Without, vec![null.clone(), one.clone()], null.clone()),
            (
                F::EntryReplaced,
                vec![list(&[1, 2, 1]), one.clone(), Value::Int64(5)],
                list(&[5, 2, 5]),
            ),
            (
                F::PlacesOf,
                vec![list(&[1, 2, 1]), one.clone()],
                Value::List(vec![Value::Int32(1), Value::Int32(3)]),
            ),
            (
                F::PlaceOf,
                vec![list(&[3, 1]), Value::Int32(1)],
                Value::Int32(2),
            ),
            (F::PlaceOf, vec![list(&[3]), one.clone()], null.clone()),
            (
                F::PlaceOf,
                vec![Value::List(vec![one.clone(), null.clone()]), null.clone()],
                Value::Int32(2),
            ),
            (F::Cardinality, vec![list(&[])], Value::Int32(0)),
            (
                F::Cardinality,
                vec![Value::List(vec![list(&[1, 2]), list(&[3, 4])])],
                Value::Int32(4),
            ),
        ] {
            let found = eval_postgres_function(function, &given);
            assert_eq!(found, Ok(made), "{function:?} {given:?}");
        }
        for function in [F::Appended, F::Without, F::PlaceOf, F::Catenated] {
            let found = eval_postgres_function(function, &[one.clone(), one.clone()]);
            assert_eq!(
                found,
                Err(ExprEvaluationError::InvalidValue),
                "{function:?}"
            );
        }
    }

    #[test]
    fn a_null_is_the_same_as_another_and_distinct_from_the_rest() {
        let is_distinct =
            |one: Value, other: Value| eval_postgres_function(F::Distinct, &[one, other]);
        for (one, other, is) in [
            (Value::Null, Value::Null, false),
            (Value::Null, Value::Int64(1), true),
            (Value::Int64(1), Value::Null, true),
            (Value::Int64(1), Value::Int64(1), false),
            (Value::Int64(1), Value::Int32(1), false),
            (Value::Int64(1), Value::Int64(2), true),
        ] {
            let found = is_distinct(one.clone(), other.clone());
            assert_eq!(found, Ok(Value::Bool(is)), "{one:?} {other:?}");
        }
        let refused = is_distinct(Value::Int64(1), Value::Text("a".to_owned()));
        assert_eq!(refused, Err(ExprEvaluationError::IncomparableValues));
    }

    #[test]
    fn arrays_are_held_against_others() {
        let nested = Value::List(vec![list(&[1, 2]), list(&[3, 4])]);
        let nulls = Value::List(vec![Value::Int64(1), Value::Null]);
        for (one, other, [overlap, contains, contained]) in [
            (list(&[1, 2]), list(&[2, 3]), [true, false, false]),
            (list(&[1, 2]), list(&[1]), [true, true, false]),
            (list(&[1]), list(&[1, 2]), [true, false, true]),
            (list(&[1]), list(&[2]), [false, false, false]),
            (list(&[1]), list(&[]), [false, true, false]),
            (
                nulls.clone(),
                Value::List(vec![Value::Null]),
                [false, false, false],
            ),
            (nulls, list(&[1]), [true, true, false]),
            (nested, list(&[4, 1]), [true, true, false]),
        ] {
            let both = [one, other];
            let found = [F::Overlap, F::Contains, F::Contained]
                .map(|function| eval_postgres_function(function, &both));
            let made = [overlap, contains, contained].map(|is| Ok(Value::Bool(is)));
            assert_eq!(found, made, "{both:?}");
        }
        let refused = eval_postgres_function(F::Overlap, &[list(&[1]), Value::Int64(1)]);
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn a_part_of_an_array_is_from_a_place_to_another() {
        let all = list(&[1, 2, 3, 4]);
        for (first, last, made) in [
            (2, 3, list(&[2, 3])),
            (1, 2, list(&[1, 2])),
            (3, i64::MAX, list(&[3, 4])),
            (-1, 1, list(&[1])),
            (3, 2, list(&[])),
            (6, 9, list(&[])),
            (1, -1, list(&[])),
        ] {
            let given = [all.clone(), Value::Int64(first), Value::Int64(last)];
            let found = eval_postgres_function(F::Slice, &given);
            assert_eq!(found, Ok(made), "{first} {last}");
        }
        let given = [all, Value::Null, Value::Int64(1)];
        assert_eq!(eval_postgres_function(F::Slice, &given), Ok(Value::Null));
    }

    #[test]
    fn a_value_takes_a_place_in_an_array() {
        let two = || list(&[1, 2]);
        let place = Value::Int32;
        let given = |array, at, value| eval_postgres_function(F::Assigned, &[array, at, value]);
        let holed = [1, 2, 0, 7].map(|value| match value {
            0 => Value::Null,
            value => Value::Int64(value),
        });
        let seven = || Value::Int64(7);
        for (array, at, made) in [
            (two(), 1, list(&[7, 2])),
            (two(), 3, list(&[1, 2, 7])),
            (two(), 4, Value::List(holed.to_vec())),
            (Value::Null, 1, list(&[7])),
            (list(&[]), 1, list(&[7])),
        ] {
            assert_eq!(given(array, place(at), seven()), Ok(made), "{at}");
        }
        let of_null = given(two(), place(1), Value::Null);
        let holed = vec![Value::Null, Value::Int64(2)];
        assert_eq!(of_null, Ok(Value::List(holed)));
        let nested = Value::List(vec![two()]);
        for (array, at, error) in [
            (two(), place(0), Undefined::FirstPlace.error()),
            (two(), place(-1), Undefined::FirstPlace.error()),
            (two(), Value::Null, Undefined::NullPlace.error()),
            (two(), Value::Bool(true), ExprEvaluationError::InvalidValue),
            (Value::Null, place(2), Undefined::FirstPlace.error()),
            (nested, place(1), Undefined::TooFewPlaces.error()),
            (
                two(),
                place(1_000_001),
                ExprEvaluationError::NumericOverflow,
            ),
        ] {
            assert_eq!(given(array, at, seven()), Err(error));
        }
        let longest = given(two(), place(1_000_000), seven()).unwrap();
        assert!(matches!(longest, Value::List(all) if all.len() == 1_000_000));
    }

    #[test]
    fn values_take_the_places_of_a_range() {
        let given = |array, first, last, values| {
            let places = [first, last].map(Value::Int32);
            let [first, last] = places;
            eval_postgres_function(F::RangeAssigned, &[array, first, last, values])
        };
        let two = || list(&[1, 2]);
        for (array, (first, last), values, made) in [
            (two(), (1, 2), list(&[8, 9]), list(&[8, 9])),
            (two(), (2, 3), list(&[8, 9, 10]), list(&[1, 8, 9])),
            (two(), (2, i32::MAX), list(&[8]), list(&[1, 8])),
            (two(), (3, 3), list(&[8]), list(&[1, 2, 8])),
            (two(), (1, 2), Value::Null, two()),
            (Value::Null, (1, 2), two(), two()),
        ] {
            let found = given(array, first, last, values);
            assert_eq!(found, Ok(made), "{first} {last}");
        }
        for (array, (first, last), values, why) in [
            (two(), (2, 4), list(&[8]), Undefined::TooFewValues),
            (two(), (2, 1), list(&[8]), Undefined::ReversedPlaces),
            (two(), (1, -1), list(&[8]), Undefined::ReversedPlaces),
            (two(), (0, 1), list(&[8, 9]), Undefined::FirstPlace),
            (list(&[]), (1, i32::MAX), list(&[8]), Undefined::OpenPlaces),
            (list(&[]), (2, 2), list(&[8]), Undefined::FirstPlace),
        ] {
            let found = given(array, first, last, values);
            assert_eq!(found, Err(why.error()), "{first} {last}");
        }
    }

    #[test]
    fn values_and_nulls_are_counted() {
        let given = [Value::Int64(1), Value::Null, list(&[]), Value::Bool(true)];
        let count = |function| eval_postgres_function(function, &given);
        assert_eq!(count(F::NullCount), Ok(Value::Int32(1)));
        assert_eq!(count(F::ValueCount), Ok(Value::Int32(3)));
    }

    #[test]
    fn an_array_has_dimensions() {
        let nested = Value::List(vec![list(&[1, 2, 3]), list(&[4, 5, 6])]);
        for (array, dimensions, count) in [
            (
                nested,
                Value::Text("[1:2][1:3]".to_owned()),
                Value::Int32(2),
            ),
            (list(&[7]), Value::Text("[1:1]".to_owned()), Value::Int32(1)),
            (list(&[]), Value::Null, Value::Null),
        ] {
            let of = |function| eval_postgres_function(function, std::slice::from_ref(&array));
            assert_eq!(of(F::Dimensions), Ok(dimensions), "{array:?}");
            assert_eq!(of(F::DimensionCount), Ok(count), "{array:?}");
        }
        for function in [F::Dimensions, F::DimensionCount] {
            let none = eval_postgres_function(function, &[Value::Int64(1)]);
            assert_eq!(none, Err(ExprEvaluationError::InvalidValue));
        }
    }

    #[test]
    fn an_array_loses_its_end() {
        let shortened = |count| {
            let given = [list(&[1, 2, 3]), Value::Int64(count)];
            eval_postgres_function(F::Shortened, &given)
        };
        assert_eq!(shortened(0), Ok(list(&[1, 2, 3])));
        assert_eq!(shortened(1), Ok(list(&[1, 2])));
        assert_eq!(shortened(3), Ok(list(&[])));
        assert_eq!(shortened(4), Err(ExprEvaluationError::InvalidValue));
        assert_eq!(shortened(-1), Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn an_array_is_filled_with_a_value() {
        let filled = |value: Value, lengths| eval_postgres_function(F::Filled, &[value, lengths]);
        let seven = Value::Int64(7);
        assert_eq!(filled(seven.clone(), list(&[2])), Ok(list(&[7, 7])));
        let nested = Value::List(vec![list(&[7, 7, 7]), list(&[7, 7, 7])]);
        assert_eq!(filled(seven.clone(), list(&[2, 3])), Ok(nested));
        let nulls = Value::List(vec![Value::Null; 2]);
        assert_eq!(filled(Value::Null, list(&[2])), Ok(nulls));
        for none in [&[][..], &[0], &[2, 0]] {
            assert_eq!(filled(seven.clone(), list(none)), Ok(list(&[])), "{none:?}");
        }
        let invalid = Err(ExprEvaluationError::InvalidValue);
        assert_eq!(filled(seven.clone(), list(&[-1])), invalid);
        let unknown = Value::List(vec![Value::Null]);
        let refused = said(filled(seven.clone(), unknown));
        assert_eq!(refused, "dimension values cannot be null");
        let whole = filled(Value::Null, list(&[1_000_000]));
        assert!(matches!(whole, Ok(Value::List(all)) if all.len() == 1_000_000));
        for long in [&[1_000_001][..], &[1_001, 1_000], &[i64::MAX, 3]] {
            let found = filled(seven.clone(), list(long));
            assert_eq!(found, Err(ExprEvaluationError::NumericOverflow), "{long:?}");
        }
    }
}
