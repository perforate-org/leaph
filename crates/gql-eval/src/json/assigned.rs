//! A document in which one value is another: `UPDATE … SET document[key] = value`.

use leaph_gql::Value;
use leaph_gql::value::json::{Json, JsonRef, Node};

use super::{INVALID, document, integer};
use crate::postgres::put_at;
use crate::scalar::ExprEvaluationError;

/// `whole` with `value` at the end of `places`, each the key of a field or the place in an array.
pub(super) fn assigned(
    whole: &Value,
    value: &Value,
    places: &[Value],
) -> Result<Value, ExprEvaluationError> {
    let one = |value: &Value| match value {
        Value::Null => Ok(Json::null()),
        value => document(value.clone()),
    };
    let value = one(value)?;
    let whole = match (whole, places) {
        (Value::Null, [Value::Text(_), ..]) => object(Vec::new())?,
        (Value::Null, _) => array(&[])?,
        (whole, _) => one(whole)?,
    };
    put(whole.root(), value.root(), places).map(Value::Json)
}

/// `whole` with `value` at the end of `places`.
fn put(
    whole: JsonRef<'_>,
    value: JsonRef<'_>,
    places: &[Value],
) -> Result<Json, ExprEvaluationError> {
    let Some((place, within)) = places.split_first() else {
        return Ok(value.to_json());
    };
    match whole.node() {
        Node::Object(fields) => {
            let key = match place {
                Value::Text(key) => key.clone(),
                place => integer(place).ok_or(INVALID)?.to_string(),
            };
            let part = whole.field(&key);
            let part = part.map_or_else(|| made(value, within), |part| put(part, value, within))?;
            let fields = fields.filter(|(other, _)| *other != key);
            let last = std::iter::once((key.as_str(), part.root()));
            object(fields.chain(last).collect())
        }
        Node::Array(items) => {
            let place = match place {
                Value::Text(place) => place.trim().parse().ok(),
                place => integer(place),
            };
            let place = place.ok_or(INVALID)?;
            let mut items: Vec<JsonRef<'_>> = items.collect();
            let length = i64::try_from(items.len()).map_err(|_| INVALID)?;
            let place = if place < 0 {
                length.checked_add(place).ok_or(INVALID)?
            } else {
                place
            };
            let place = usize::try_from(place).map_err(|_| INVALID)?;
            let part = items.get(place);
            let part =
                part.map_or_else(|| made(value, within), |part| put(*part, value, within))?;
            let null = Json::null();
            put_at(&mut items, place, part.root(), null.root())?;
            array(&items)
        }
        // It has no parts.
        _ => Err(INVALID),
    }
}

/// What has `value` at the end of `places` and nothing else.
fn made(value: JsonRef<'_>, places: &[Value]) -> Result<Json, ExprEvaluationError> {
    let Some((place, within)) = places.split_first() else {
        return Ok(value.to_json());
    };
    let part = made(value, within)?;
    if let Value::Text(key) = place {
        return object(vec![(key.as_str(), part.root())]);
    }
    // There is no end to count from.
    let place = integer(place).ok_or(INVALID)?.max(0);
    let place = usize::try_from(place).map_err(|_| INVALID)?;
    let null = Json::null();
    let mut items = Vec::new();
    put_at(&mut items, place, part.root(), null.root())?;
    array(&items)
}

fn object(fields: Vec<(&str, JsonRef<'_>)>) -> Result<Json, ExprEvaluationError> {
    Json::object(fields).map_err(|_| INVALID)
}

fn array(items: &[JsonRef<'_>]) -> Result<Json, ExprEvaluationError> {
    Json::array(items.iter().copied()).map_err(|_| INVALID)
}

#[cfg(test)]
mod tests {
    use leaph_gql::Value;

    use super::assigned;
    use crate::scalar::ExprEvaluationError;

    fn spelled(whole: &str) -> Value {
        match whole {
            "" => Value::Null,
            whole => Value::Json(whole.parse().unwrap()),
        }
    }

    /// The places in `path`, one after each dot: the numbers, `?` for NULL, and texts, which may
    /// be in quotes.
    fn places(path: &str) -> Vec<Value> {
        let place = |place: &str| match place.parse() {
            Ok(number) => Value::Int64(number),
            Err(_) if place == "?" => Value::Null,
            Err(_) => Value::Text(place.trim_matches('\'').to_owned()),
        };
        path.split('.').map(place).collect()
    }

    #[test]
    fn a_value_takes_a_place_in_a_document() {
        let whole = r#"{"a":{"b":[1,2]},"n":null,"k":1}"#;
        // Each answer is the one of PostgreSQL 18.
        for (whole, path, made) in [
            (whole, "a.b.0", r#"{"a":{"b":[9,2]},"n":null,"k":1}"#),
            (whole, "a.b.-1", r#"{"a":{"b":[1,9]},"n":null,"k":1}"#),
            (whole, "a.b.-2", r#"{"a":{"b":[9,2]},"n":null,"k":1}"#),
            (
                whole,
                "a.b.4",
                r#"{"a":{"b":[1,2,null,null,9]},"n":null,"k":1}"#,
            ),
            (whole, "a.b.'1'", r#"{"a":{"b":[1,9]},"n":null,"k":1}"#),
            (whole, "k", r#"{"a":{"b":[1,2]},"n":null,"k":9}"#),
            (
                whole,
                "z.b.2",
                r#"{"a":{"b":[1,2]},"n":null,"k":1,"z":{"b":[null,null,9]}}"#,
            ),
            (whole, "z.-1", r#"{"a":{"b":[1,2]},"n":null,"k":1,"z":[9]}"#),
            (whole, "0", r#"{"a":{"b":[1,2]},"n":null,"k":1,"0":9}"#),
            ("", "a.1", r#"{"a":[null,9]}"#),
            ("", "1", "[null,9]"),
            ("", "'1'", r#"{"1":9}"#),
        ] {
            let given = assigned(&spelled(whole), &spelled("9"), &places(path));
            assert_eq!(given, Ok(spelled(made)), "{whole} {path}");
        }
        let given = assigned(&Value::Null, &Value::Null, &places("a"));
        assert_eq!(given, Ok(spelled(r#"{"a":null}"#)));
    }

    #[test]
    fn a_document_has_no_such_place() {
        let whole = r#"{"a":{"b":[1,2]},"n":null,"k":1}"#;
        let (invalid, long) = (
            &ExprEvaluationError::InvalidValue,
            &ExprEvaluationError::NumericOverflow,
        );
        for (whole, path, error) in [
            (whole, "a.b.-3", invalid),
            (whole, "a.b.x", invalid),
            (whole, "a.b.?", invalid),
            (whole, "n.b", invalid),
            (whole, "k.b", invalid),
            (whole, "z.?", invalid),
            (whole, "?", invalid),
            ("", "-1", invalid),
            ("5", "a", invalid),
            (whole, "a.b.1000000", long),
            (whole, "z.1000000", long),
        ] {
            let given = assigned(&spelled(whole), &spelled("9"), &places(path));
            assert_eq!(given.as_ref(), Err(error), "{whole} {path}");
        }
    }
}
