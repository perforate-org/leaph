//! The labels of an enumerated type, whose order is their own.

use leaph_gql::Value;
use leaph_gql::postgres::PostgresFunction;

use super::INVALID;
use crate::json::integer;
use crate::scalar::ExprEvaluationError;
use crate::wrong::Unknown;

/// What `function` makes of a value and the labels of a type, if it is one of these.
pub(super) fn made(
    function: PostgresFunction,
    arguments: &[Value],
) -> Option<Result<Value, ExprEvaluationError>> {
    if let (PostgresFunction::Labelled, [value, Value::List(labels), Value::Text(of)]) =
        (function, arguments)
    {
        return Some(labelled(value, labels, of));
    }
    let [value, Value::List(labels)] = arguments else {
        return None;
    };
    Some(match function {
        PostgresFunction::LabelPlace => place(value, labels),
        PostgresFunction::LabelAt => at(value, labels),
        _ => return None,
    })
}

/// The place of `value` among `labels`, from 1 on.
fn place(value: &Value, labels: &[Value]) -> Result<Value, ExprEvaluationError> {
    let before = labels.iter().position(|label| label == value);
    let place = before.and_then(|before| i32::try_from(before).ok()?.checked_add(1));
    place.map(Value::Int32).ok_or(INVALID)
}

/// `value`, or each of an array, where it is among `labels`, those of the type called `of`.
fn labelled(value: &Value, labels: &[Value], of: &str) -> Result<Value, ExprEvaluationError> {
    match value {
        Value::Null => Ok(Value::Null),
        Value::List(all) => {
            let all = all.iter().map(|value| labelled(value, labels, of));
            all.collect::<Result<_, _>>().map(Value::List)
        }
        value if labels.contains(value) => Ok(value.clone()),
        Value::Text(label) => Err(Unknown::Label(label.clone(), of.to_owned()).error()),
        _ => Err(INVALID),
    }
}

/// Which of `labels` is at `place`.
fn at(place: &Value, labels: &[Value]) -> Result<Value, ExprEvaluationError> {
    let before = integer(place).and_then(|place| usize::try_from(place).ok()?.checked_sub(1));
    let label = before.and_then(|before| labels.get(before));
    label.cloned().ok_or(INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::eval_postgres_function;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    #[test]
    fn labels_are_in_the_order_of_their_type() {
        let labels = Value::List(["sad", "ok", "happy"].map(text).into());
        let unlike = |label: &str| {
            let why = Unknown::Label(label.to_owned(), "mood".to_owned());
            assert_eq!(
                why.to_string(),
                format!("invalid input value for enum mood: \"{label}\"")
            );
            Err(why.error())
        };
        let made = |function, value| {
            let mut arguments = vec![value, labels.clone()];
            arguments.extend((function == PostgresFunction::Labelled).then(|| text("mood")));
            eval_postgres_function(function, &arguments)
        };
        for (function, value, expected) in [
            (
                PostgresFunction::LabelPlace,
                text("sad"),
                Ok(Value::Int32(1)),
            ),
            (
                PostgresFunction::LabelPlace,
                text("happy"),
                Ok(Value::Int32(3)),
            ),
            (PostgresFunction::LabelPlace, text("glad"), Err(INVALID)),
            (PostgresFunction::LabelPlace, Value::Null, Ok(Value::Null)),
            (PostgresFunction::LabelAt, Value::Int32(1), Ok(text("sad"))),
            (
                PostgresFunction::LabelAt,
                Value::Int64(3),
                Ok(text("happy")),
            ),
            (PostgresFunction::LabelAt, Value::Int64(0), Err(INVALID)),
            (PostgresFunction::LabelAt, Value::Int64(4), Err(INVALID)),
            (PostgresFunction::Labelled, text("ok"), Ok(text("ok"))),
            (PostgresFunction::Labelled, text("OK"), unlike("OK")),
            (PostgresFunction::Labelled, Value::Int64(1), Err(INVALID)),
            (PostgresFunction::Labelled, Value::Null, Ok(Value::Null)),
            (
                PostgresFunction::Labelled,
                Value::List(vec![text("ok"), Value::Null]),
                Ok(Value::List(vec![text("ok"), Value::Null])),
            ),
            (
                PostgresFunction::Labelled,
                Value::List(vec![text("ok"), text("glad")]),
                unlike("glad"),
            ),
        ] {
            assert_eq!(
                made(function, value.clone()),
                expected,
                "{function:?} {value:?}"
            );
        }
    }
}
