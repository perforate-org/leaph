//! What the aggregates that go by the order of their values make of those collected.

use leaph_gql::Value;
use leaph_gql::ast::BinaryOp;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::value::group_key::GroupKey;

use super::INVALID;
use crate::scalar::{ExprEvaluationError, eval_binary_expr};

/// What `function` makes of values in their order, if it is one of these.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let (function, values, fractions): (Percentile, _, _) = match (function, arguments) {
        (PostgresFunction::MostFrequent, [Value::List(values)]) => {
            return Some(Ok(most_frequent(values)));
        }
        (PostgresFunction::PercentileContinuous, [Value::List(values), fractions]) => {
            (between, values, fractions)
        }
        (PostgresFunction::PercentileDiscrete, [Value::List(values), fractions]) => {
            (first_reaching, values, fractions)
        }
        _ => return None,
    };
    let values: Vec<_> = present(values).collect();
    if values.is_empty() {
        return Some(Ok(Value::Null));
    }
    let of_one = |fraction: &Value| match fraction {
        Value::Null => Ok(Value::Null),
        _ => function(&values, share(fraction)?),
    };
    Some(if let Value::List(fractions) = fractions {
        let each: Result<_, _> = fractions.iter().map(of_one).collect();
        each.map(Value::List)
    } else {
        of_one(fractions)
    })
}

/// What is so far into values, of which there are some.
type Percentile = fn(&[&Value], f64) -> Result<Value, ExprEvaluationError>;

/// Those of `values` that are not NULL.
fn present(values: &[Value]) -> impl Iterator<Item = &Value> {
    values.iter().filter(|value| **value != Value::Null)
}

/// The value that comes most often, the first of those that come as often: those alike are side
/// by side.
fn most_frequent(values: &[Value]) -> Value {
    let mut most = (0_usize, None);
    let mut run = (0_usize, None);
    for value in present(values) {
        let key = GroupKey::new(value.clone());
        let so_far = if run.1.as_ref() == Some(&key) {
            run.0
        } else {
            0
        };
        run = (so_far.saturating_add(1), Some(key));
        if run.0 > most.0 {
            most = (run.0, Some(value));
        }
    }
    most.1.cloned().unwrap_or(Value::Null)
}

/// The share of all that `fraction` is.
fn share(fraction: &Value) -> Result<f64, ExprEvaluationError> {
    let number = Some(fraction).filter(|fraction| fraction.is_numeric());
    let share = number.and_then(Value::as_f64).ok_or(INVALID)?;
    if (0.0..=1.0).contains(&share) {
        Ok(share)
    } else {
        Err(ExprEvaluationError::NumericOverflow)
    }
}

/// The first value by which there are `share` of all `values`.
fn first_reaching(values: &[&Value], share: f64) -> Result<Value, ExprEvaluationError> {
    let (rank, _) = place((share * count(values.len())).ceil() - 1.0);
    values
        .get(rank)
        .map(|value| (*value).clone())
        .ok_or(INVALID)
}

/// What is `share` of the way from the first of `values` to the last, between the two beside it.
fn between(values: &[&Value], share: f64) -> Result<Value, ExprEvaluationError> {
    let (rank, rest) = place(share * count(values.len().saturating_sub(1)));
    let below = values.get(rank).ok_or(INVALID)?;
    // There is none after the last, which is the end of the way.
    let above = values.get(rank.saturating_add(1)).unwrap_or(below);
    if let (Value::Duration(..), Value::Duration(..)) = (below, above) {
        let apart = eval_binary_expr((*above).clone(), BinaryOp::Sub, (*below).clone())?;
        let part = eval_binary_expr(apart, BinaryOp::Mul, Value::Float64(rest))?;
        return eval_binary_expr((*below).clone(), BinaryOp::Add, part);
    }
    let number = |value: &Value| {
        let number = Some(value).filter(|value| value.is_numeric());
        number.and_then(Value::as_f64).ok_or(INVALID)
    };
    let (below, above) = (number(below)?, number(above)?);
    Ok(Value::Float64(rest.mul_add(above - below, below)))
}

#[expect(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "there are no more values than a float counts"
)]
const fn count(values: usize) -> f64 {
    values as f64
}

/// The place that `rank` is at or after, and how far after.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a place below the first is the first, and there is nothing at one after the last"
)]
fn place(rank: f64) -> (usize, f64) {
    let whole = rank.floor().max(0.0);
    (whole as usize, rank - whole)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    const CONTINUOUS: PostgresFunction = PostgresFunction::PercentileContinuous;
    const DISCRETE: PostgresFunction = PostgresFunction::PercentileDiscrete;

    fn values(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
    }

    fn at(function: PostgresFunction, all: &Value, fraction: Value) -> Value {
        eval_postgres_function(function, &[all.clone(), fraction]).unwrap()
    }

    #[test]
    fn a_percentile_is_one_of_the_values_or_between_two() {
        let all = values(&[10, 20, 40, 80]);
        for (fraction, between, reached) in [
            (0.0, 10.0, 10),
            (0.25, 17.5, 10),
            (0.26, 17.8, 20),
            (0.5, 30.0, 20),
            (0.9, 68.0, 80),
            (1.0, 80.0, 80),
        ] {
            let fraction = Value::Float64(fraction);
            let Value::Float64(found) = at(CONTINUOUS, &all, fraction.clone()) else {
                panic!("a float");
            };
            assert!((found - between).abs() < 1e-9, "{fraction:?}: {found}");
            let found = at(DISCRETE, &all, fraction);
            assert_eq!(found, Value::Int64(reached));
        }
    }

    #[test]
    fn percentiles_go_by_the_order_that_there_is() {
        let down = values(&[80, 40, 20, 10]);
        let quarter = Value::Float64(0.25);
        assert_eq!(at(DISCRETE, &down, quarter.clone()), Value::Int64(80));
        assert_eq!(at(CONTINUOUS, &down, quarter), Value::Float64(50.0));
    }

    #[test]
    fn several_fractions_have_a_percentile_each() {
        let all = values(&[1, 2, 3]);
        let some = Value::List(vec![Value::Float64(1.0), Value::Null, Value::Int64(0)]);
        let ends = |[last, first]: [Value; 2]| Value::List(vec![last, Value::Null, first]);
        let whole = ends([Value::Int64(3), Value::Int64(1)]);
        assert_eq!(at(DISCRETE, &all, some.clone()), whole);
        let float = ends([Value::Float64(3.0), Value::Float64(1.0)]);
        assert_eq!(at(CONTINUOUS, &all, some), float);
    }

    #[test]
    fn nothing_is_of_no_values() {
        let half = Value::Float64(0.5);
        for none in [values(&[]), Value::List(vec![Value::Null])] {
            assert_eq!(at(CONTINUOUS, &none, half.clone()), Value::Null);
            assert_eq!(at(DISCRETE, &none, half.clone()), Value::Null);
            let most = eval_postgres_function(PostgresFunction::MostFrequent, &[none]);
            assert_eq!(most, Ok(Value::Null));
        }
        assert_eq!(at(DISCRETE, &values(&[1]), Value::Null), Value::Null);
    }

    #[test]
    fn what_is_no_share_is_refused() {
        let refuse =
            |all, fraction| eval_postgres_function(CONTINUOUS, &[all, fraction]).unwrap_err();
        for beyond in [-0.1, 1.1, f64::NAN] {
            let why = refuse(values(&[1]), Value::Float64(beyond));
            assert_eq!(why, ExprEvaluationError::NumericOverflow, "{beyond}");
        }
        let text = || Value::Text("a".to_owned());
        assert_eq!(
            refuse(values(&[1]), text()),
            ExprEvaluationError::InvalidValue
        );
        let texts = Value::List(vec![text()]);
        let why = refuse(texts, Value::Float64(0.5));
        assert_eq!(why, ExprEvaluationError::InvalidValue);
    }

    #[test]
    fn a_percentile_of_intervals_is_an_interval() {
        let hours = |hours: i64| Value::Duration(0, hours * 3_600_000_000_000);
        let all = Value::List(vec![hours(1), hours(4)]);
        let third = Value::Float64(0.5);
        let half = Value::Duration(0, 9_000_000_000_000);
        assert_eq!(at(CONTINUOUS, &all, third.clone()), half);
        assert_eq!(at(DISCRETE, &all, third), hours(1));
    }

    #[test]
    fn the_first_of_the_most_frequent_is_told() {
        let most = |all: &[i64]| {
            eval_postgres_function(PostgresFunction::MostFrequent, &[values(all)]).unwrap()
        };
        assert_eq!(most(&[1, 2, 2, 3, 3]), Value::Int64(2));
        assert_eq!(most(&[3, 3, 3, 2, 2, 1]), Value::Int64(3));
        assert_eq!(most(&[1, 2, 2]), Value::Int64(2));
        assert_eq!(most(&[7]), Value::Int64(7));
    }
}
