//! Rounding, signs, and the greatest of several values.

use std::cmp::Ordering;

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::value::json::Node;

use super::INVALID;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, cast_to_decimal, compare_property_values};

/// What becomes of the digits that are left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cut {
    /// The number is the nearest, a tie away from zero.
    Rounded,
    /// They are dropped.
    Dropped,
}

/// `number` without its fraction. A float stays one, whose ties go to the even number, and an
/// integer becomes one.
pub(super) fn whole(number: &Value, cut: Cut) -> Result<Value, ExprEvaluationError> {
    if let Value::Decimal(number) = number {
        return Ok(Value::Decimal(match cut {
            Cut::Rounded => number.round(0),
            Cut::Dropped => number.trunc(),
        }));
    }
    let number = float(number)?;
    Ok(Value::Float64(match cut {
        Cut::Rounded => number.round_ties_even(),
        Cut::Dropped => number.trunc(),
    }))
}

/// `value` as it is before it becomes an integer: [`whole`], also of what is in a list or a
/// document, if it is a number that has a fraction, and as it was if not.
pub(super) fn nearest(value: &Value) -> Result<Value, ExprEvaluationError> {
    match value {
        Value::Decimal(_) | Value::Float32(_) | Value::Float64(_) => whole(value, Cut::Rounded),
        Value::List(all) => all
            .iter()
            .map(nearest)
            .collect::<Result<_, _>>()
            .map(Value::List),
        Value::Json(document) => {
            let number = matches!(document.root().node(), Node::Number(_));
            let number = number.then(|| document.to_string().parse().ok()).flatten();
            number.map_or_else(
                || Ok(value.clone()),
                |number| whole(&Value::Decimal(number), Cut::Rounded),
            )
        }
        value => Ok(value.clone()),
    }
}

/// How many digits after the point say all of `number`.
pub(super) fn place_count(number: &Value) -> Result<Value, ExprEvaluationError> {
    if !number.is_numeric() {
        return Err(INVALID);
    }
    let places = i32::try_from(cast_to_decimal(number)?.scale());
    let places = places.map_err(|_| ExprEvaluationError::NumericOverflow)?;
    Ok(Value::Int32(places))
}

/// `number` with `places` digits after the point, or with as many zeros before it where that is
/// below zero.
pub(super) fn to_places(
    number: &Value,
    places: &Value,
    cut: Cut,
) -> Result<Value, ExprEvaluationError> {
    if !number.is_numeric() {
        return Err(INVALID);
    }
    let number = cast_to_decimal(number)?;
    let places = integer(places).ok_or(INVALID)?;
    if places >= 0 && cut == Cut::Rounded {
        let places = u32::try_from(places).unwrap_or(u32::MAX);
        return Ok(Value::Decimal(number.round(places)));
    }
    if places >= i64::from(number.scale()) {
        return Ok(Value::Decimal(number));
    }
    if places < -i64::from(Decimal::DIGITS) {
        return Ok(Value::Decimal(Decimal::from(0_i64)));
    }
    let overflow = ExprEvaluationError::NumericOverflow;
    let unit = unit(places).ok_or(overflow)?;
    let rest = number.checked_rem(unit).map_err(|_| overflow)?;
    let below = number.checked_sub(rest).map_err(|_| overflow)?;
    let is_far = || {
        let left = unit.checked_sub(rest.abs());
        left.is_ok_and(|left| left <= rest.abs())
    };
    let cut = if cut == Cut::Dropped || !is_far() {
        Ok(below)
    } else if number.is_negative() {
        below.checked_sub(unit)
    } else {
        below.checked_add(unit)
    };
    cut.map(Value::Decimal).map_err(|_| overflow)
}

/// The number whose only digit is a 1 that has `places` digits after the point, or as many zeros
/// after it.
fn unit(places: i64) -> Option<Decimal> {
    let zeros = u32::try_from(places.unsigned_abs()).ok()?;
    if places >= 0 {
        return Decimal::new(1, zeros);
    }
    Decimal::new(10_i128.checked_pow(zeros)?, 0)
}

/// 1, 0 or -1 as `number` is above, at or below zero: a decimal of a decimal, or else a float.
pub(super) fn sign(number: &Value) -> Result<Value, ExprEvaluationError> {
    if let Value::Decimal(number) = number {
        let sign = match (number.is_zero(), number.is_negative()) {
            (true, _) => 0_i64,
            (false, true) => -1,
            (false, false) => 1,
        };
        return Ok(Value::Decimal(Decimal::from(sign)));
    }
    let number = float(number)?;
    let is_zero = number == 0.0;
    Ok(Value::Float64(if is_zero { 0.0 } else { number.signum() }))
}

fn float(number: &Value) -> Result<f64, ExprEvaluationError> {
    let number = Some(number).filter(|number| number.is_numeric());
    number.and_then(Value::as_f64).ok_or(INVALID)
}

/// The one of `values` that is `most` beside each other, of those that are not NULL.
pub(super) fn extreme(values: &[Value], most: Ordering) -> Result<Value, ExprEvaluationError> {
    let mut found = &Value::Null;
    for value in values.iter().filter(|value| **value != Value::Null) {
        let is_more = || match compare_property_values(value, found) {
            Some(order) => Ok(order == most),
            None => Err(ExprEvaluationError::IncomparableValues),
        };
        if *found == Value::Null || is_more()? {
            found = value;
        }
    }
    Ok(found.clone())
}

#[cfg(test)]
mod tests {
    use leaph_decimal::Decimal;
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn exact(spelt: &str) -> Value {
        Value::Decimal(spelt.parse::<Decimal>().expect("a decimal"))
    }

    #[test]
    fn a_number_is_cut_to_places() {
        let (round, trunc) = (PostgresFunction::Round, PostgresFunction::Truncate);
        for (function, number, places, cut) in [
            (round, "1.005", 2, "1.01"),
            (round, "-1.005", 2, "-1.01"),
            (round, "1.5", 40, "1.5"),
            (round, "1249.99", -2, "1200"),
            (round, "1250", -2, "1300"),
            (round, "-1250", -2, "-1300"),
            (round, "-1249", -2, "-1200"),
            (round, "7", -1, "10"),
            (round, "7", -39, "0"),
            (trunc, "2.567", 2, "2.56"),
            (trunc, "-2.567", 2, "-2.56"),
            (trunc, "2.567", 3, "2.567"),
            (trunc, "2.5", 9, "2.5"),
            (trunc, "2.567", 0, "2"),
            (trunc, "1299", -2, "1200"),
        ] {
            let given = [exact(number), Value::Int32(places)];
            let found = eval_postgres_function(function, &given);
            assert_eq!(found, Ok(exact(cut)), "{function:?} {number} {places}");
        }
        let given = [Value::Int64(15), Value::Int64(-1)];
        assert_eq!(eval_postgres_function(round, &given), Ok(exact("20")));
        let given = [exact("7"), Value::Int64(-38)];
        let far = eval_postgres_function(round, &given);
        assert_eq!(far, Err(ExprEvaluationError::NumericOverflow));
        let given = [Value::Text(String::from("a")), Value::Int64(1)];
        let refused = eval_postgres_function(round, &given);
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn a_number_without_its_fraction_is_of_its_kind() {
        let of = |function, number| eval_postgres_function(function, &[number]);
        let (round, trunc) = (PostgresFunction::Round, PostgresFunction::Truncate);
        let sign = PostgresFunction::Sign;
        for (function, number, whole) in [
            (round, exact("2.5"), exact("3")),
            (round, exact("-2.5"), exact("-3")),
            (round, Value::Float64(2.5), Value::Float64(2.0)),
            (round, Value::Float64(3.5), Value::Float64(4.0)),
            (round, Value::Int64(5), Value::Float64(5.0)),
            (trunc, exact("-2.9"), exact("-2")),
            (trunc, Value::Float64(-2.9), Value::Float64(-2.0)),
            (sign, exact("-0.5"), exact("-1")),
            (sign, exact("0"), exact("0")),
            (sign, exact("0.5"), exact("1")),
            (sign, Value::Int64(-3), Value::Float64(-1.0)),
            (sign, Value::Float64(0.0), Value::Float64(0.0)),
            (sign, Value::Null, Value::Null),
        ] {
            let shown = format!("{function:?} {number:?}");
            assert_eq!(of(function, number), Ok(whole), "{shown}");
        }
        let refused = of(sign, Value::Bool(true));
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn what_becomes_an_integer_is_the_nearest() {
        let of = |value| eval_postgres_function(PostgresFunction::Nearest, &[value]);
        let document = |spelt: &str| Value::Json(spelt.parse().expect("a document"));
        for (value, nearest) in [
            (exact("2.5"), exact("3")),
            (Value::Float64(2.5), Value::Float64(2.0)),
            (Value::Float32(1.5), Value::Float64(2.0)),
            (Value::Int64(5), Value::Int64(5)),
            (Value::Text("1.5".to_owned()), Value::Text("1.5".to_owned())),
            (Value::Null, Value::Null),
            (
                Value::List(vec![exact("1.5"), Value::Null]),
                Value::List(vec![exact("2"), Value::Null]),
            ),
            (document("2.5"), exact("3")),
            (document("\"2.5\""), document("\"2.5\"")),
        ] {
            let shown = format!("{value:?}");
            assert_eq!(of(value), Ok(nearest), "{shown}");
        }
    }

    #[test]
    fn the_greatest_and_the_least_are_of_what_is_no_null() {
        let (greatest, least) = (PostgresFunction::Greatest, PostgresFunction::Least);
        let all = [
            Value::Null,
            Value::Int64(2),
            exact("3.5"),
            Value::Null,
            Value::Int64(1),
        ];
        assert_eq!(eval_postgres_function(greatest, &all), Ok(exact("3.5")));
        assert_eq!(eval_postgres_function(least, &all), Ok(Value::Int64(1)));
        let none = eval_postgres_function(greatest, &[Value::Null]);
        assert_eq!(none, Ok(Value::Null));
        let mixed = [Value::Int64(1), Value::Bool(true)];
        let refused = eval_postgres_function(least, &mixed);
        assert_eq!(refused, Err(ExprEvaluationError::IncomparableValues));
    }
}
