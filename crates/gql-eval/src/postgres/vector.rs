//! Vectors of floats, and how far they are from each other.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::value::vector::{Distance, Vector, VectorError};

use crate::json::integer;
use crate::scalar::ExprEvaluationError;

/// What `function` makes of vectors, if it is one of these.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    let made = match arguments {
        [Value::Vector(one)] => of_one(function, one).map(Ok),
        [Value::Vector(one), Value::Vector(other)] => of_two(function, one, other),
        [Value::Vector(whole), start, count] if function == PostgresFunction::PartOfVector => {
            Some(part(whole, start, count)?.map(Value::Vector))
        }
        _ => None,
    };
    made.map(|made| made.map_err(ExprEvaluationError::Vector))
}

/// `count` of the numbers of `whole` from the one at `start` on.
fn part(whole: &Vector, start: &Value, count: &Value) -> Option<Result<Vector, VectorError>> {
    let short = |value| i32::try_from(integer(value)?).ok();
    Some(whole.part(short(start)?, short(count)?))
}

/// What `function` makes of `vector`, if it is one of these.
fn of_one(function: PostgresFunction, vector: &Vector) -> Option<Value> {
    Some(match function {
        PostgresFunction::NumbersCounted => Value::Int32(i32::try_from(vector.dimensions()).ok()?),
        PostgresFunction::Norm => Value::Float64(vector.norm()),
        PostgresFunction::Normalized => Value::Vector(vector.normalized()),
        _ => return None,
    })
}

/// What `function` makes of two vectors, if it is one of these.
fn of_two(
    function: PostgresFunction,
    one: &Vector,
    other: &Vector,
) -> Option<Result<Value, VectorError>> {
    let far = |distance: Distance| distance.between(one, other).map(Value::Float64);
    let each = |each: fn(f32, f32) -> f32| one.with(other, each).map(Value::Vector);
    Some(match function {
        PostgresFunction::Euclidean => far(Distance::Euclidean),
        PostgresFunction::CosineDistance => far(Distance::Cosine),
        PostgresFunction::NegativeInner => far(Distance::NegativeInner),
        PostgresFunction::Taxicab => far(Distance::Taxicab),
        PostgresFunction::InnerProduct => {
            // `0.0 - x` is no `-0`.
            let negated = Distance::NegativeInner.between(one, other);
            negated.map(|negated| Value::Float64(0.0 - negated))
        }
        PostgresFunction::NumbersAdded => each(|a, b| a + b),
        PostgresFunction::NumbersTaken => each(|a, b| a - b),
        PostgresFunction::NumbersMultiplied => each(|a, b| a * b),
        PostgresFunction::NumbersJoined => one.followed_by(other).map(Value::Vector),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::eval_postgres_function;
    use PostgresFunction as F;

    fn vector(text: &str) -> Value {
        Value::Vector(text.parse().unwrap())
    }

    #[test]
    fn vectors_are_so_far_from_each_other() {
        // What pgvector's own tests have.
        for (function, one, other, far) in [
            (F::Euclidean, "[0,0]", "[3,4]", 5.0),
            (F::InnerProduct, "[1,2]", "[3,4]", 11.0),
            (F::NegativeInner, "[1,2]", "[3,4]", -11.0),
            (F::CosineDistance, "[1,2]", "[2,4]", 0.0),
            (F::CosineDistance, "[1,1]", "[1,1]", 0.0),
            (F::CosineDistance, "[1,0]", "[0,2]", 1.0),
            (F::CosineDistance, "[1,1]", "[-1,-1]", 2.0),
            (F::Taxicab, "[0,0]", "[3,4]", 7.0),
        ] {
            let made = eval_postgres_function(function, &[vector(one), vector(other)]);
            assert_eq!(made, Ok(Value::Float64(far)), "{function:?} {one} {other}");
        }
        let unequal = eval_postgres_function(F::Euclidean, &[vector("[1,2]"), vector("[3]")]);
        let why = VectorError::Unequal(2, 1);
        assert_eq!(unequal, Err(ExprEvaluationError::Vector(why)));
    }

    #[test]
    fn a_vector_is_made_of_others() {
        for (function, one, other, made) in [
            (F::NumbersAdded, "[1,2,3]", "[4,5,6]", "[5,7,9]"),
            (F::NumbersTaken, "[1,2,3]", "[4,5,6]", "[-3,-3,-3]"),
            (F::NumbersMultiplied, "[1,2,3]", "[4,5,6]", "[4,10,18]"),
            (F::NumbersJoined, "[1,2,3]", "[4,5]", "[1,2,3,4,5]"),
        ] {
            let all = [vector(one), vector(other)];
            assert_eq!(eval_postgres_function(function, &all), Ok(vector(made)));
        }
        let great = [vector("[3e38]"), vector("[3e38]")];
        let why = ExprEvaluationError::Vector(VectorError::TooGreat);
        assert_eq!(eval_postgres_function(F::NumbersAdded, &great), Err(why));
        let normalized = eval_postgres_function(F::Normalized, &[vector("[3,4]")]);
        assert_eq!(normalized, Ok(vector("[0.6,0.8]")));
        let norm = eval_postgres_function(F::Norm, &[vector("[3,4]")]);
        assert_eq!(norm, Ok(Value::Float64(5.0)));
        let many = eval_postgres_function(F::NumbersCounted, &[vector("[3,4,5]")]);
        assert_eq!(many, Ok(Value::Int32(3)));
    }

    #[test]
    fn a_vector_has_parts() {
        let part = |start, count| {
            let all = [
                vector("[1,2,3,4,5]"),
                Value::Int32(start),
                Value::Int32(count),
            ];
            eval_postgres_function(F::PartOfVector, &all)
        };
        assert_eq!(part(1, 3), Ok(vector("[1,2,3]")));
        assert_eq!(part(3, 9), Ok(vector("[3,4,5]")));
        assert_eq!(part(-1, 3), Ok(vector("[1]")));
        let none = ExprEvaluationError::Vector(VectorError::Empty);
        assert_eq!(part(3, 0), Err(none));
    }
}
