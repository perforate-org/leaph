//! Roots, quotients, divisors and shares of numbers, and the bits of integers.

use std::ops::RangeInclusive;

use leaph_decimal::Decimal;
use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;

use super::INVALID;
use crate::json::integer;
use crate::scalar::{ExprEvaluationError, cast_to_decimal, compare_property_values, incomparable};
use crate::wrong::Undefined;

const OVERFLOW: ExprEvaluationError = ExprEvaluationError::NumericOverflow;

/// What `function` makes of numbers, if it is one of theirs.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    Some(match (function, arguments) {
        (PostgresFunction::CubeRoot, [number]) => {
            float(number).map(|number| Value::Float64(number.cbrt()))
        }
        (PostgresFunction::Angle, [y, x]) => float(y)
            .and_then(|y| Ok(y.atan2(float(x)?)))
            .map(Value::Float64),
        (PostgresFunction::AreaSine, [number]) => {
            float(number).map(|number| Value::Float64(number.asinh()))
        }
        (PostgresFunction::AreaCosine, [number]) => area(number, 1.0..=f64::INFINITY, f64::acosh),
        (PostgresFunction::AreaTangent, [number]) => area(number, -1.0..=1.0, f64::atanh),
        (PostgresFunction::WholeQuotient, [left, right]) => quotient(left, right),
        (PostgresFunction::CommonDivisor, [one, other]) => divisor(one, other).and_then(narrow),
        (PostgresFunction::CommonMultiple, [one, other]) => multiple(one, other).and_then(narrow),
        (PostgresFunction::Factorial, [number]) => factorial(number),
        (PostgresFunction::Bucket, [value, Value::List(least)]) => among(value, least),
        (PostgresFunction::Bucket, [number, low, high, count]) => share(number, [low, high], count),
        (PostgresFunction::BitXor, [one, other]) => {
            both(one, other).map(|(one, other)| Value::Int64(one ^ other))
        }
        (PostgresFunction::BitNot, [number]) => whole(number).map(|number| Value::Int64(!number)),
        (PostgresFunction::ShiftedLeft, [number, count]) => shifted(number, count, Way::Left),
        (PostgresFunction::ShiftedRight, [number, count]) => shifted(number, count, Way::Right),
        _ => return None,
    })
}

fn float(number: &Value) -> Result<f64, ExprEvaluationError> {
    let number = Some(number).filter(|number| number.is_numeric());
    number.and_then(Value::as_f64).ok_or(INVALID)
}

/// What `of` makes of a number that is `within` those that it is of.
fn area(
    number: &Value,
    within: RangeInclusive<f64>,
    of: fn(f64) -> f64,
) -> Result<Value, ExprEvaluationError> {
    let number = float(number)?;
    let is_within = within.contains(&number);
    let of = is_within.then(|| Value::Float64(of(number)));
    of.ok_or_else(|| Undefined::OutsideDomain.error())
}

fn whole(number: &Value) -> Result<i64, ExprEvaluationError> {
    integer(number).ok_or(INVALID)
}

fn both(one: &Value, other: &Value) -> Result<(i64, i64), ExprEvaluationError> {
    Ok((whole(one)?, whole(other)?))
}

/// How many times `right` goes into `left`, towards zero.
fn quotient(left: &Value, right: &Value) -> Result<Value, ExprEvaluationError> {
    if ![left, right].iter().all(|side| side.is_numeric()) {
        return Err(INVALID);
    }
    let (left, right) = (cast_to_decimal(left)?, cast_to_decimal(right)?);
    if right.is_zero() {
        return Err(ExprEvaluationError::DivisionByZero);
    }
    let rest = left.checked_rem(right).map_err(|_| OVERFLOW)?;
    let quotient = left
        .checked_sub(rest)
        .and_then(|all| all.checked_div(right));
    quotient.map(Value::Decimal).map_err(|_| OVERFLOW)
}

/// The greatest integer that both are made of, which is no less than 0.
fn divisor(one: &Value, other: &Value) -> Result<u64, ExprEvaluationError> {
    let (one, other) = both(one, other)?;
    let (mut one, mut other) = (one.unsigned_abs(), other.unsigned_abs());
    while other != 0 {
        (one, other) = (other, one % other);
    }
    Ok(one)
}

/// The least that is made of both, or 0 where one is.
fn multiple(one: &Value, other: &Value) -> Result<u64, ExprEvaluationError> {
    let common = divisor(one, other)?;
    let (one, other) = both(one, other)?;
    let part = one.unsigned_abs().checked_div(common).unwrap_or(0);
    part.checked_mul(other.unsigned_abs()).ok_or(OVERFLOW)
}

fn narrow(number: u64) -> Result<Value, ExprEvaluationError> {
    let number = i64::try_from(number).map_err(|_| OVERFLOW)?;
    Ok(Value::Int64(number))
}

fn factorial(number: &Value) -> Result<Value, ExprEvaluationError> {
    let number = whole(number)?;
    if number < 0 {
        return Err(Undefined::NegativeFactorial.error());
    }
    let number = u32::try_from(number).map_err(|_| OVERFLOW)?;
    let mut all = 1..=i128::from(number);
    let product = all.try_fold(1_i128, i128::checked_mul);
    let product = product.and_then(|product| Decimal::new(product, 0));
    product.map(Value::Decimal).ok_or(OVERFLOW)
}

/// How many of `least`, which are in order, are no greater than `value`.
fn among(value: &Value, least: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut least_of = least.iter();
    if let Some(other) = least_of.find(|one| compare_property_values(one, value).is_none()) {
        return Err(incomparable(value, ">=", other));
    }
    let is_before =
        |one: &Value| compare_property_values(one, value).is_some_and(std::cmp::Ordering::is_le);
    let count = least.partition_point(is_before);
    i32::try_from(count).map(Value::Int32).map_err(|_| OVERFLOW)
}

/// Which of `count` parts of what is from `low` to `high` the `number` is in, from 1; 0 before
/// them, and one more than there are after. The first may be the greater end.
fn share(
    number: &Value,
    [low, high]: [&Value; 2],
    count: &Value,
) -> Result<Value, ExprEvaluationError> {
    let count = whole(count)?;
    let ends = [number, low, high];
    if !ends.iter().all(|end| end.is_numeric()) {
        return Err(INVALID);
    }
    if count <= 0 {
        return Err(Undefined::NoBuckets.error());
    }
    let is_float = |end: &&Value| matches!(end, Value::Float64(_) | Value::Float32(_));
    let (from_low, width) = if ends.iter().any(is_float) {
        let [number, low, high] = ends.map(float);
        let (number, low, high) = (number?, low?, high?);
        if [number, low, high].iter().any(|end| end.is_nan()) {
            return Err(Undefined::NoNumber.error());
        }
        if low.is_infinite() || high.is_infinite() {
            return Err(Undefined::InfiniteBounds.error());
        }
        (Measure::Float(number - low), Measure::Float(high - low))
    } else {
        let [number, low, high] = ends.map(cast_to_decimal);
        let (number, low, high) = (number?, low?, high?);
        let from_low = number.checked_sub(low).map_err(|_| OVERFLOW)?;
        let width = high.checked_sub(low).map_err(|_| OVERFLOW)?;
        (Measure::Exact(from_low), Measure::Exact(width))
    };
    let place = from_low.share_of(width, count)?;
    i32::try_from(place).map(Value::Int32).map_err(|_| OVERFLOW)
}

/// How far one number is from another.
#[derive(Clone, Copy)]
enum Measure {
    Exact(Decimal),
    Float(f64),
}

impl Measure {
    /// Which of `count` parts of `width` it ends in, from 1.
    fn share_of(self, width: Self, count: i64) -> Result<i64, ExprEvaluationError> {
        let after = count.checked_add(1).ok_or(OVERFLOW)?;
        match (self, width) {
            (Self::Exact(own), Self::Exact(width)) => {
                if width.is_zero() {
                    return Err(Undefined::EqualBounds.error());
                }
                if own.is_negative() != width.is_negative() && !own.is_zero() {
                    return Ok(0);
                }
                if own.abs() >= width.abs() {
                    return Ok(after);
                }
                let parts = own.checked_mul(Decimal::from(count));
                let part = parts.and_then(|parts| parts.checked_div(width));
                let part = i64::try_from(part.map_err(|_| OVERFLOW)?.trunc().mantissa());
                part.ok()
                    .and_then(|part| part.checked_add(1))
                    .ok_or(OVERFLOW)
            }
            (Self::Float(own), Self::Float(width)) => {
                let part = own / width;
                if width == 0.0 {
                    return Err(Undefined::EqualBounds.error());
                }
                if part.is_nan() {
                    return Err(INVALID);
                }
                if part < 0.0 {
                    return Ok(0);
                }
                if part >= 1.0 {
                    return Ok(after);
                }
                // There are fewer parts than an integer of 32 bits tells.
                let count = i32::try_from(count).map_err(|_| OVERFLOW)?;
                let part = Decimal::from_f64((part * f64::from(count)).trunc());
                let part = part.and_then(|part| i64::try_from(part.mantissa()).ok());
                part.and_then(|part| part.checked_add(1))
                    .map(|part| part.min(i64::from(count)))
                    .ok_or(OVERFLOW)
            }
            (Self::Exact(_), Self::Float(_)) | (Self::Float(_), Self::Exact(_)) => Err(INVALID),
        }
    }
}

/// Which way bits go.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Left,
    Right,
}

/// `number` with its bits so many places on, of which there are as many as its type has. The
/// `count` is taken modulo that.
fn shifted(number: &Value, count: &Value, way: Way) -> Result<Value, ExprEvaluationError> {
    let count = whole(count)?;
    let places = |most: i64| u32::try_from(count.rem_euclid(most)).map_err(|_| INVALID);
    Ok(Value::Int64(match (number, way) {
        (Value::Int32(number), Way::Left) => i64::from(number.wrapping_shl(places(32)?)),
        (Value::Int32(number), Way::Right) => i64::from(number.wrapping_shr(places(32)?)),
        (number, Way::Left) => whole(number)?.wrapping_shl(places(64)?),
        (number, Way::Right) => whole(number)?.wrapping_shr(places(64)?),
    }))
}

#[cfg(test)]
mod tests {
    use crate::wrong::said;
    use leaph_decimal::Decimal;
    use leaph_gql::Value;
    use leaph_gql::postgres::PostgresFunction as F;

    use crate::postgres::eval_postgres_function;
    use crate::scalar::ExprEvaluationError;

    fn exact(spelt: &str) -> Value {
        Value::Decimal(spelt.parse::<Decimal>().expect("a decimal"))
    }

    const INT: fn(i64) -> Value = Value::Int64;

    #[test]
    fn integers_have_divisors_and_multiples() {
        for (one, other, divisor, multiple) in [
            (12, 18, 6, 36),
            (-12, 18, 6, 36),
            (0, 5, 5, 0),
            (0, 0, 0, 0),
            (7, 3, 1, 21),
        ] {
            let of = |function| eval_postgres_function(function, &[INT(one), INT(other)]);
            assert_eq!(of(F::CommonDivisor), Ok(INT(divisor)), "{one} {other}");
            assert_eq!(of(F::CommonMultiple), Ok(INT(multiple)), "{one} {other}");
        }
        let far = eval_postgres_function(F::CommonDivisor, &[INT(i64::MIN), INT(0)]);
        assert_eq!(far, Err(ExprEvaluationError::NumericOverflow));
        let far = eval_postgres_function(F::CommonMultiple, &[INT(i64::MAX), INT(2)]);
        assert_eq!(far, Err(ExprEvaluationError::NumericOverflow));
    }

    #[test]
    fn a_quotient_is_whole_and_a_factorial_exact() {
        for (left, right, quotient) in [("7", "2", "3"), ("-7", "2", "-3"), ("7.5", "0.5", "15")] {
            let found = eval_postgres_function(F::WholeQuotient, &[exact(left), exact(right)]);
            assert_eq!(found, Ok(exact(quotient)), "{left} {right}");
        }
        let nothing = eval_postgres_function(F::WholeQuotient, &[INT(1), INT(0)]);
        assert_eq!(nothing, Err(ExprEvaluationError::DivisionByZero));
        let text = Value::Text("1".to_owned());
        let refused = eval_postgres_function(F::WholeQuotient, &[INT(1), text]);
        assert_eq!(refused, Err(ExprEvaluationError::InvalidValue));
        let factorial = |number| eval_postgres_function(F::Factorial, &[INT(number)]);
        assert_eq!(factorial(0), Ok(exact("1")));
        assert_eq!(factorial(25), Ok(exact("15511210043330985984000000")));
        let below = said(factorial(-1));
        assert_eq!(below, "factorial of a negative number is undefined");
        assert_eq!(factorial(40), Err(ExprEvaluationError::NumericOverflow));
    }

    #[test]
    fn a_number_is_in_a_part_of_what_is_between_two() {
        let of = |number: &Value, low: &Value, high: &Value, count| {
            let given = [number.clone(), low.clone(), high.clone(), INT(count)];
            eval_postgres_function(F::Bucket, &given)
        };
        for (number, part) in [
            ("-0.1", 0),
            ("0", 1),
            ("1.9", 1),
            ("2", 2),
            ("9.9", 5),
            ("10", 6),
        ] {
            let found = of(&exact(number), &INT(0), &INT(10), 5);
            assert_eq!(found, Ok(Value::Int32(part)), "{number}");
            let float = Value::Float64(number.parse().expect("a float"));
            let found = of(&float, &INT(0), &INT(10), 5);
            assert_eq!(found, Ok(Value::Int32(part)), "{number} as a float");
        }
        for (number, part) in [(11, 0), (10, 1), (8, 2), (1, 5), (0, 6), (-1, 6)] {
            let found = of(&INT(number), &INT(10), &INT(0), 5);
            assert_eq!(found, Ok(Value::Int32(part)), "{number}");
            let found = of(&INT(number), &Value::Float64(10.0), &INT(0), 5);
            assert_eq!(found, Ok(Value::Int32(part)), "{number} as a float");
        }
        let equal = "lower bound cannot equal upper bound";
        let none = "count must be greater than zero";
        for (high, count, why) in [
            (INT(0), 5, equal),
            (Value::Float64(0.0), 5, equal),
            (INT(10), 0, none),
        ] {
            let refused = of(&INT(1), &INT(0), &high, count);
            assert_eq!(said(refused), why, "{high:?}");
        }
        for (odd, why) in [
            (
                f64::NAN,
                "operand, lower bound, and upper bound cannot be NaN",
            ),
            (f64::INFINITY, "lower and upper bounds must be finite"),
        ] {
            let refused = of(&INT(1), &INT(0), &Value::Float64(odd), 5);
            assert_eq!(said(refused), why, "{odd}");
        }
        let least = Value::List(vec![INT(1), INT(3), INT(4), INT(6)]);
        for (value, count) in [(0, 0), (1, 1), (5, 3), (9, 4)] {
            let found = eval_postgres_function(F::Bucket, &[INT(value), least.clone()]);
            assert_eq!(found, Ok(Value::Int32(count)), "{value}");
        }
        let text = Value::Text("1".to_owned());
        let refused = eval_postgres_function(F::Bucket, &[text, least]);
        assert_eq!(said(refused), "operator does not exist: text >= bigint");
    }

    #[test]
    fn bits_are_turned_and_moved() {
        let short = Value::Int32;
        for (function, given, made) in [
            (F::BitXor, vec![INT(5), INT(3)], 6),
            (F::BitNot, vec![INT(5)], -6),
            (F::ShiftedLeft, vec![INT(1), INT(4)], 16),
            (F::ShiftedLeft, vec![INT(1), INT(65)], 2),
            (F::ShiftedLeft, vec![short(1), INT(31)], i64::from(i32::MIN)),
            (F::ShiftedLeft, vec![short(1), INT(33)], 2),
            (F::ShiftedRight, vec![INT(-16), INT(2)], -4),
            (F::ShiftedRight, vec![short(16), INT(34)], 4),
        ] {
            let found = eval_postgres_function(function, &given);
            assert_eq!(found, Ok(INT(made)), "{function:?} {given:?}");
        }
    }

    #[test]
    fn a_float_has_a_root_and_an_angle() {
        let root = eval_postgres_function(F::CubeRoot, &[INT(27)]);
        assert_eq!(root, Ok(Value::Float64(3.0)));
        let angle = eval_postgres_function(F::Angle, &[INT(1), INT(0)]);
        assert_eq!(angle, Ok(Value::Float64(std::f64::consts::FRAC_PI_2)));
    }

    #[test]
    fn the_area_functions_are_of_what_they_have() {
        let near = |function, number: f64, wanted: f64| {
            let found = eval_postgres_function(function, &[Value::Float64(number)]);
            let Ok(Value::Float64(found)) = found else {
                panic!("{function:?} {number}: {found:?}");
            };
            assert!((found - wanted).abs() < 1e-14, "{function:?} {number}");
        };
        near(F::AreaSine, 1.0, 0.881_373_587_019_543);
        near(F::AreaCosine, 2.0, 1.316_957_896_924_816_6);
        near(F::AreaCosine, 1.0, 0.0);
        near(F::AreaTangent, 0.5, 0.549_306_144_334_054_8);
        for (function, number) in [
            (F::AreaCosine, 0.5),
            (F::AreaTangent, 2.0),
            (F::AreaTangent, -1.5),
        ] {
            let found = eval_postgres_function(function, &[Value::Float64(number)]);
            assert_eq!(said(found), "input is out of range", "{function:?}");
        }
        let text = Value::Text("1".to_owned());
        let found = eval_postgres_function(F::AreaSine, &[text]);
        assert_eq!(found, Err(ExprEvaluationError::InvalidValue));
    }

    #[test]
    fn a_number_has_as_many_places_as_it_needs() {
        for (number, places) in [("1.500", 1), ("1200", 0), ("0.00", 0), ("-0.125", 3)] {
            let found = eval_postgres_function(F::PlaceCount, &[exact(number)]);
            assert_eq!(found, Ok(Value::Int32(places)), "{number}");
            let found = eval_postgres_function(F::Unpadded, &[exact(number)]);
            assert_eq!(found, Ok(exact(number)), "{number}");
        }
        let whole = eval_postgres_function(F::Unpadded, &[INT(3)]);
        assert_eq!(whole, Ok(exact("3")));
        for function in [F::PlaceCount, F::Unpadded] {
            let text = Value::Text("1".to_owned());
            let found = eval_postgres_function(function, &[text]);
            assert_eq!(
                found,
                Err(ExprEvaluationError::InvalidValue),
                "{function:?}"
            );
        }
    }
}
