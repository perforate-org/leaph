//! Arrays made of others, and what they have in them. The places are counted from 1.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;

use super::INVALID;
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
}
