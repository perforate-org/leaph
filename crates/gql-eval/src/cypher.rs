//! Cypher's functions ([`CypherFunction`]) and operators ([`CypherOperator`]).

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "what a function does not take, of whatever kind, it refuses"
)]

mod operator;
mod when;

use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::ast::{CypherFunction, ValueType};

pub use operator::{CypherOperator, eval_cypher_operator};

use crate::cast::eval_cast_expr;
use crate::scalar::{ExprEvaluationError, compare_property_values, numeric_to_i128};

/// The type of any text.
const TEXT: ValueType = ValueType::String {
    min_length: None,
    max_length: None,
};

const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// The most entries that `range` makes, so that no call takes all memory.
const MOST: u64 = 1 << 20;

/// What `function` makes of `args`: `NULL` if one of them is. `keys` and `properties` take a
/// record, so a host gives a vertex or an edge as the record of its properties. A `truncate` that
/// is given no date or time is of now, which a host gives it.
///
/// # Errors
///
/// Returns [`ExprEvaluationError::InvalidValue`] for an argument that `function` does not take.
pub fn eval_cypher_function(
    function: CypherFunction,
    args: &[Value],
) -> Result<Value, ExprEvaluationError> {
    if args.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    match (function, args) {
        (CypherFunction::Replace, [Value::Text(text), Value::Text(from), Value::Text(to)]) => {
            Ok(Value::Text(text.replace(from.as_str(), to)))
        }
        (CypherFunction::Split, [Value::Text(text), by]) => {
            let parts = split(text, &separators(by)?);
            Ok(Value::List(parts.into_iter().map(Value::Text).collect()))
        }
        (CypherFunction::Substring, [Value::Text(text), from, rest @ ..]) => {
            let length = rest.first().map_or(Ok(usize::MAX), place)?;
            let some = text.chars().skip(place(from)?).take(length);
            Ok(Value::Text(some.collect()))
        }
        (CypherFunction::Reverse, [Value::Text(text)]) => {
            Ok(Value::Text(text.chars().rev().collect()))
        }
        (CypherFunction::Reverse, [Value::List(all)]) => {
            Ok(Value::List(all.iter().rev().cloned().collect()))
        }
        (CypherFunction::Keys, [Value::Record(fields)]) => {
            let names = fields.iter().map(|(name, _)| Value::Text(name.clone()));
            Ok(Value::List(names.collect()))
        }
        (CypherFunction::Properties, [record @ Value::Record(_)]) => Ok(record.clone()),
        (CypherFunction::Range, [from, to, rest @ ..]) => {
            let step = rest.first().map_or(Ok(1), integer)?;
            range(integer(from)?, integer(to)?, step)
        }
        (CypherFunction::Head, [Value::List(all)]) => {
            Ok(all.first().cloned().unwrap_or(Value::Null))
        }
        (CypherFunction::Last, [Value::List(all)]) => {
            Ok(all.last().cloned().unwrap_or(Value::Null))
        }
        (CypherFunction::Tail, [Value::List(all)]) => {
            Ok(Value::List(all.iter().skip(1).cloned().collect()))
        }
        (CypherFunction::IsEmpty, [of]) => match of {
            Value::Text(text) => Ok(Value::Bool(text.is_empty())),
            Value::List(all) => Ok(Value::Bool(all.is_empty())),
            Value::Record(fields) => Ok(Value::Bool(fields.is_empty())),
            _ => Err(INVALID),
        },
        (CypherFunction::ToBoolean, [of]) => truth(of),
        (CypherFunction::ToInteger, [of]) => whole(of),
        (CypherFunction::ToFloat, [of]) => match of {
            Value::Text(text) => Ok(read(text).map_or(Value::Null, Value::Float64)),
            of => of.as_f64().map(Value::Float64).ok_or(INVALID),
        },
        (CypherFunction::ToString, [of]) => match of {
            Value::List(_) | Value::Record(_) => Err(INVALID),
            of => eval_cast_expr(of.clone(), &TEXT),
        },
        (CypherFunction::Sign, [of]) => {
            let beside = compare_property_values(of, &Value::Int64(0));
            let sign = beside.filter(|_| of.is_numeric()).ok_or(INVALID)?;
            Ok(Value::Int64(match sign {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            }))
        }
        (function, args) => when::made(function, args).unwrap_or(Err(INVALID)),
    }
}

/// The truth value that `of` is or says, `NULL` if its text says none.
fn truth(of: &Value) -> Result<Value, ExprEvaluationError> {
    match of {
        Value::Bool(_) => Ok(of.clone()),
        Value::Text(text) if text.trim().eq_ignore_ascii_case("true") => Ok(Value::Bool(true)),
        Value::Text(text) if text.trim().eq_ignore_ascii_case("false") => Ok(Value::Bool(false)),
        Value::Text(_) => Ok(Value::Null),
        of => integer(of).map(|number| Value::Bool(number != 0)),
    }
}

/// The integer that `of` is or says, without its fraction, `NULL` if its text says none.
fn whole(of: &Value) -> Result<Value, ExprEvaluationError> {
    match of {
        Value::Bool(truth) => Ok(Value::Int64(i64::from(*truth))),
        Value::Text(text) => {
            let number = text.trim().parse().ok();
            let number = number.or_else(|| cut(read(text)?));
            Ok(number.map_or(Value::Null, Value::Int64))
        }
        of => {
            let number = of.as_i128().map(|number| i64::try_from(number).ok());
            let number = number.unwrap_or_else(|| cut(of.as_f64()?));
            number.map(Value::Int64).ok_or(INVALID)
        }
    }
}

/// The number that `text` says.
fn read(text: &str) -> Option<f64> {
    let text = text.trim();
    // `inf` and `nan` are numbers only where they are told in full.
    let is_number = text.contains(|letter: char| letter.is_ascii_digit());
    is_number.then(|| text.parse().ok()).flatten()
}

/// `number` without its fraction.
fn cut(number: f64) -> Option<i64> {
    let whole = numeric_to_i128(&Value::Float64(number.trunc())).ok()?;
    i64::try_from(whole).ok()
}

/// What `split` parts a text by: a text, or any of a list of them.
fn separators(by: &Value) -> Result<Vec<&str>, ExprEvaluationError> {
    let all = if let Value::List(all) = by {
        all.as_slice()
    } else {
        std::slice::from_ref(by)
    };
    let texts = all.iter().map(|each| {
        let Value::Text(text) = each else {
            return Err(INVALID);
        };
        Ok(text.as_str())
    });
    texts.collect()
}

/// The parts of `text` between `separators`, or its characters where those are all empty.
fn split(text: &str, separators: &[&str]) -> Vec<String> {
    let separators = separators.iter().filter(|each| !each.is_empty());
    let separators: Vec<_> = separators.collect();
    if separators.is_empty() {
        return text.chars().map(String::from).collect();
    }
    let mut parts = Vec::new();
    let mut part = String::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let after = separators.iter().find_map(|each| rest.strip_prefix(**each));
        if let Some(after) = after {
            parts.push(std::mem::take(&mut part));
            rest = after;
        } else {
            part.push(next);
            rest = rest.strip_prefix(next).unwrap_or_default();
        }
    }
    parts.push(part);
    parts
}

/// The integers from `from` to `to`, both among them, `step` apart.
fn range(from: i64, to: i64, step: i64) -> Result<Value, ExprEvaluationError> {
    let apart = usize::try_from(step.unsigned_abs()).map_err(|_| INVALID)?;
    if apart == 0 {
        return Err(INVALID);
    }
    let (least, most) = if step > 0 { (from, to) } else { (to, from) };
    if least > most {
        return Ok(Value::List(Vec::new()));
    }
    if most.abs_diff(least) / step.unsigned_abs() >= MOST {
        return Err(INVALID);
    }
    let all: Vec<_> = if step > 0 {
        (from..=to).step_by(apart).map(Value::Int64).collect()
    } else {
        let down = (to..=from).rev().step_by(apart);
        down.map(Value::Int64).collect()
    };
    Ok(Value::List(all))
}

/// How far into a text `value` says.
fn place(value: &Value) -> Result<usize, ExprEvaluationError> {
    usize::try_from(integer(value)?).map_err(|_| INVALID)
}

fn integer(value: &Value) -> Result<i64, ExprEvaluationError> {
    let value = value.as_i128().and_then(|value| i64::try_from(value).ok());
    value.ok_or(INVALID)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;
    use leaph_gql::ast::CypherFunction as F;

    use super::eval_cypher_function;
    use crate::scalar::ExprEvaluationError;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn texts(all: &[&str]) -> Value {
        Value::List(all.iter().copied().map(text).collect())
    }

    fn ints(all: &[i64]) -> Value {
        Value::List(all.iter().copied().map(Value::Int64).collect())
    }

    #[test]
    fn each_makes_what_cypher_says() {
        let int = Value::Int64;
        let record = Value::Record(vec![("a".to_owned(), int(1))]);
        for (function, args, made) in [
            (
                F::Replace,
                vec![text("banana"), text("an"), text("o")],
                text("booa"),
            ),
            (
                F::Split,
                vec![text("a,b,,c"), text(",")],
                texts(&["a", "b", "", "c"]),
            ),
            (
                F::Split,
                vec![text("a,b; c"), texts(&["", ",", "; "])],
                texts(&["a", "b", "c"]),
            ),
            (F::Split, vec![text("日本"), text("")], texts(&["日", "本"])),
            (
                F::Substring,
                vec![text("日本語です"), int(1), int(2)],
                text("本語"),
            ),
            (F::Substring, vec![text("abc"), int(1)], text("bc")),
            (F::Substring, vec![text("abc"), int(9)], text("")),
            (F::Reverse, vec![text("abc")], text("cba")),
            (F::Reverse, vec![ints(&[1, 2, 3])], ints(&[3, 2, 1])),
            (F::Reverse, vec![Value::Null], Value::Null),
            (F::Head, vec![ints(&[1, 2])], int(1)),
            (F::Head, vec![ints(&[])], Value::Null),
            (F::Last, vec![ints(&[1, 2])], int(2)),
            (F::Last, vec![ints(&[])], Value::Null),
            (F::Tail, vec![ints(&[1, 2])], ints(&[2])),
            (F::Tail, vec![ints(&[])], ints(&[])),
            (F::Keys, vec![record.clone()], texts(&["a"])),
            (F::Properties, vec![record.clone()], record),
            (F::Range, vec![int(1), int(3)], ints(&[1, 2, 3])),
            (F::Range, vec![int(0), int(10), int(4)], ints(&[0, 4, 8])),
            (F::Range, vec![int(5), int(0), int(-2)], ints(&[5, 3, 1])),
            (F::Range, vec![int(3), int(1)], ints(&[])),
            (F::Range, vec![int(1), int(3), int(-1)], ints(&[])),
            (F::Range, vec![int(2), int(2)], ints(&[2])),
            (
                F::Range,
                vec![int(i64::MAX - 1), int(i64::MAX)],
                ints(&[i64::MAX - 1, i64::MAX]),
            ),
        ] {
            let found = eval_cypher_function(function, &args);
            assert_eq!(found, Ok(made), "{} {args:?}", function.name());
        }
    }

    #[test]
    fn a_value_says_another() {
        let (int, float) = (Value::Int64, Value::Float64);
        for (function, of, made) in [
            (F::IsEmpty, text(""), Value::Bool(true)),
            (F::IsEmpty, text("a"), Value::Bool(false)),
            (F::IsEmpty, ints(&[]), Value::Bool(true)),
            (F::IsEmpty, Value::Record(Vec::new()), Value::Bool(true)),
            (F::ToBoolean, Value::Bool(true), Value::Bool(true)),
            (F::ToBoolean, text(" True"), Value::Bool(true)),
            (F::ToBoolean, text("FALSE"), Value::Bool(false)),
            (F::ToBoolean, text("f alse"), Value::Null),
            (F::Sign, int(-7), int(-1)),
            (F::Sign, float(0.0), int(0)),
            (F::Sign, float(0.5), int(1)),
            (F::ToBoolean, int(0), Value::Bool(false)),
            (F::ToBoolean, int(2), Value::Bool(true)),
            (F::ToInteger, text("42"), int(42)),
            (F::ToInteger, text(" -2.9 "), int(-2)),
            (F::ToInteger, text("9223372036854775807"), int(i64::MAX)),
            (F::ToInteger, text(""), Value::Null),
            (F::ToInteger, text("foo"), Value::Null),
            (F::ToInteger, text("1e30"), Value::Null),
            (F::ToInteger, float(82.9), int(82)),
            (F::ToInteger, Value::Bool(true), int(1)),
            (F::ToFloat, text("3.5"), float(3.5)),
            (F::ToFloat, text("nan"), Value::Null),
            (F::ToFloat, text("foo"), Value::Null),
            (F::ToFloat, int(3), float(3.0)),
            (F::ToString, int(3), text("3")),
            (F::ToString, float(2.3), text("2.3")),
            (F::ToString, Value::Bool(true), text("true")),
            (F::ToString, Value::Null, Value::Null),
        ] {
            let found = eval_cypher_function(function, std::slice::from_ref(&of));
            assert_eq!(found, Ok(made), "{} {of:?}", function.name());
        }
        for (function, of) in [
            (F::IsEmpty, int(1)),
            (F::Sign, text("1")),
            (F::ToBoolean, float(1.0)),
            (F::ToBoolean, ints(&[])),
            (F::ToInteger, ints(&[])),
            (F::ToInteger, float(1e30)),
            (F::ToFloat, Value::Bool(true)),
            (F::ToString, ints(&[])),
        ] {
            let found = eval_cypher_function(function, std::slice::from_ref(&of));
            assert!(found.is_err(), "{} {of:?}", function.name());
        }
    }

    #[test]
    fn what_none_of_them_takes_is_refused() {
        let int = Value::Int64;
        for (function, args) in [
            (F::Replace, vec![int(1), text("a"), text("b")]),
            (F::Split, vec![text("a"), ints(&[1])]),
            (F::Substring, vec![text("abc"), int(-1)]),
            (F::Substring, vec![text("abc"), int(0), int(-1)]),
            (F::Range, vec![int(1), int(3), int(0)]),
            (F::Range, vec![int(1), int((1 << 20) + 1)]),
            (F::Range, vec![int(i64::MIN), int(i64::MAX)]),
            (F::Head, vec![int(1)]),
        ] {
            let found = eval_cypher_function(function, &args);
            let refused = Err(ExprEvaluationError::InvalidValue);
            assert_eq!(found, refused, "{} {args:?}", function.name());
        }
        // One less is made.
        let most = eval_cypher_function(F::Range, &[int(1), int(1 << 20)]);
        assert!(matches!(most, Ok(Value::List(all)) if all.len() == 1 << 20));
    }
}
