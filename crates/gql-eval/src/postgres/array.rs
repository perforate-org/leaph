//! Arrays made of others, and what they have in them. The places are counted from 1.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;

use super::INVALID;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, compare_property_values};

/// The entries of an array, of which a NULL has none.
fn entries(array: &Value) -> Result<&[Value], ExprEvaluationError> {
    match array {
        Value::List(entries) => Ok(entries),
        Value::Null => Ok(&[]),
        _ => Err(INVALID),
    }
}

/// `array` with `more` after it.
pub(super) fn followed(array: &Value, more: &[Value]) -> Result<Value, ExprEvaluationError> {
    Ok(Value::List([entries(array)?, more].concat()))
}

/// `entry` and `array` after it.
pub(super) fn after(entry: &Value, array: &Value) -> Result<Value, ExprEvaluationError> {
    let first = std::slice::from_ref(entry);
    Ok(Value::List([first, entries(array)?].concat()))
}

/// The entries of `one` and of `other`; NULL of two that are.
pub(super) fn joined(one: &Value, other: &Value) -> Result<Value, ExprEvaluationError> {
    if [one, other] == [&Value::Null; 2] {
        return Ok(Value::Null);
    }
    followed(one, entries(other)?)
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
        _ => return None,
    })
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

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn list(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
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
    fn values_and_nulls_are_counted() {
        let given = [Value::Int64(1), Value::Null, list(&[]), Value::Bool(true)];
        let count = |function| eval_postgres_function(function, &given);
        assert_eq!(count(F::NullCount), Ok(Value::Int32(1)));
        assert_eq!(count(F::ValueCount), Ok(Value::Int32(3)));
    }
}
