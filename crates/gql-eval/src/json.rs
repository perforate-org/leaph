//! What the functions of JSON documents give, by the rules of PostgreSQL's `jsonb`.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a value of any kind that a rule does not name is refused or made a document"
)]

use leaph_gql::Value;
use leaph_gql::json::JsonFunction;
use leaph_gql::value::json::{Absent, Json, JsonRef, Node};

use crate::scalar::ExprEvaluationError;

/// An operand of a kind that the function does not take.
const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// What `function` makes of `arguments`.
///
/// Where a document is wanted, a text is one that spells it, and any other value is what
/// [`Json::of`] makes of it. A null makes everything a NULL but what a document is built of.
///
/// # Errors
///
/// [`ExprEvaluationError::InvalidValue`] where there are too few or too many arguments, or one is
/// of a kind that the function does not take.
pub fn eval_json_function(
    function: JsonFunction,
    arguments: Vec<Value>,
) -> Result<Value, ExprEvaluationError> {
    match function {
        JsonFunction::BuildObject => return built(&arguments),
        JsonFunction::BuildArray => return array(&arguments),
        JsonFunction::OrNull => {
            let [value] = <[_; 1]>::try_from(arguments).map_err(|_| INVALID)?;
            return Json::of(&value).map(Value::Json).ok_or(INVALID);
        }
        _ if arguments.contains(&Value::Null) => return Ok(Value::Null),
        JsonFunction::ToJson => {
            let [value] = <[_; 1]>::try_from(arguments).map_err(|_| INVALID)?;
            return Json::of(&value).map(Value::Json).ok_or(INVALID);
        }
        JsonFunction::Aggregated => {
            return match arguments.as_slice() {
                [Value::List(all)] if all.is_empty() => Ok(Value::Null),
                [Value::List(all)] => array(all),
                _ => Err(INVALID),
            };
        }
        JsonFunction::AggregatedPairs => {
            return match arguments.as_slice() {
                [Value::List(all)] if all.is_empty() => Ok(Value::Null),
                [Value::List(all)] => paired(all),
                _ => Err(INVALID),
            };
        }
        _ => {}
    }
    let mut arguments = arguments.into_iter();
    let whole = document(arguments.next().ok_or(INVALID)?)?;
    of_document(function, whole.root(), arguments.as_slice())
}

/// `value`, where a document is wanted.
fn document(value: Value) -> Result<Json, ExprEvaluationError> {
    match value {
        Value::Json(whole) => Ok(whole),
        Value::Text(text) => text.parse().map_err(|_| INVALID),
        value => Json::of(&value).ok_or(INVALID),
    }
}

/// What `function` makes of the document `whole` and of `others`.
fn of_document(
    function: JsonFunction,
    whole: JsonRef<'_>,
    others: &[Value],
) -> Result<Value, ExprEvaluationError> {
    let other = || match others {
        [other] => Ok(other),
        _ => Err(INVALID),
    };
    let other_document = || document(other()?.clone());
    Ok(match function {
        JsonFunction::Get => part(whole, other()?)?.map_or(Value::Null, kept),
        JsonFunction::GetText => part(whole, other()?)?.map_or(Value::Null, shown),
        JsonFunction::Extract => whole.at(texts(others)?).map_or(Value::Null, kept),
        JsonFunction::ExtractText => whole.at(texts(others)?).map_or(Value::Null, shown),
        JsonFunction::Contains => Value::Bool(whole.contains(other_document()?.root())),
        JsonFunction::Contained => Value::Bool(other_document()?.root().contains(whole)),
        JsonFunction::Exists => match other()? {
            Value::Text(key) => Value::Bool(whole.has_key(key)),
            _ => return Err(INVALID),
        },
        JsonFunction::ExistsAny => {
            Value::Bool(texts(others)?.into_iter().any(|key| whole.has_key(key)))
        }
        JsonFunction::ExistsAll => {
            Value::Bool(texts(others)?.into_iter().all(|key| whole.has_key(key)))
        }
        JsonFunction::Concat => {
            let both = whole.concat(other_document()?.root());
            Value::Json(both.map_err(|_| INVALID)?)
        }
        JsonFunction::Delete => Value::Json(without(whole, other()?).ok_or(INVALID)?),
        JsonFunction::DeletePath => {
            let rest = whole.without(&texts(others)?);
            Value::Json(rest.map_err(|_| INVALID)?)
        }
        JsonFunction::Set => Value::Json(set(whole, others)?),
        JsonFunction::TypeOf if others.is_empty() => Value::Text(kind(whole).to_owned()),
        JsonFunction::ArrayLength if others.is_empty() => match whole.node() {
            Node::Array(items) => {
                let count = i32::try_from(items.count());
                Value::Int32(count.map_err(|_| ExprEvaluationError::NumericOverflow)?)
            }
            _ => return Err(INVALID),
        },
        JsonFunction::TypeOf
        | JsonFunction::ArrayLength
        | JsonFunction::BuildObject
        | JsonFunction::BuildArray
        | JsonFunction::ToJson
        | JsonFunction::Aggregated
        | JsonFunction::AggregatedPairs
        | JsonFunction::OrNull => return Err(INVALID),
    })
}

fn kept(part: JsonRef<'_>) -> Value {
    Value::Json(part.to_json())
}

/// `part` as a text: that of a string is the string itself, and `null` is nothing.
fn shown(part: JsonRef<'_>) -> Value {
    match part.node() {
        Node::Null => Value::Null,
        Node::Text(text) => Value::Text(text.to_owned()),
        _ => Value::Text(part.to_string()),
    }
}

/// The part of `whole` that `key`, the key of a field or the place in an array, is of.
fn part<'a>(whole: JsonRef<'a>, key: &Value) -> Result<Option<JsonRef<'a>>, ExprEvaluationError> {
    match key {
        Value::Text(key) => Ok(whole.field(key)),
        place => Ok(whole.item(integer(place).ok_or(INVALID)?)),
    }
}

/// `value`, if it is an integer of up to 64 bits.
pub(crate) fn integer(value: &Value) -> Option<i64> {
    match *value {
        Value::Int8(value) => Some(value.into()),
        Value::Int16(value) => Some(value.into()),
        Value::Int32(value) => Some(value.into()),
        Value::Int64(value) => Some(value),
        Value::Uint8(value) => Some(value.into()),
        Value::Uint16(value) => Some(value.into()),
        Value::Uint32(value) => Some(value.into()),
        Value::Uint64(value) => value.try_into().ok(),
        _ => None,
    }
}

/// The texts of `values`: they are the texts, or a list of them.
fn texts(values: &[Value]) -> Result<Vec<&str>, ExprEvaluationError> {
    let all = match values {
        [Value::List(all)] => all,
        all => all,
    };
    let texts = all.iter().map(|value| match value {
        Value::Text(text) => Ok(text.as_str()),
        _ => Err(INVALID),
    });
    texts.collect()
}

/// `whole` without `what`: a key, a place in an array, or a list of keys.
fn without(whole: JsonRef<'_>, what: &Value) -> Option<Json> {
    match what {
        Value::Text(key) => whole.without_key(key),
        Value::List(keys) => {
            let mut keys = keys.iter();
            keys.try_fold(whole.to_json(), |whole, key| match key {
                Value::Text(key) => whole.root().without_key(key),
                _ => None,
            })
        }
        place => whole.without_item(integer(place)?),
    }
}

/// `jsonb_set(whole, path, value [, whether to make it])`
fn set(whole: JsonRef<'_>, others: &[Value]) -> Result<Json, ExprEvaluationError> {
    let (path, value, absent) = match others {
        [path, value] | [path, value, Value::Bool(true)] => (path, value, Absent::Made),
        [path, value, Value::Bool(false)] => (path, value, Absent::Left),
        _ => return Err(INVALID),
    };
    let value = document(value.clone())?;
    let path = texts(std::slice::from_ref(path))?;
    let whole = whole.set(&path, value.root(), absent);
    whole.map_err(|_| INVALID)
}

fn kind(whole: JsonRef<'_>) -> &'static str {
    match whole.node() {
        Node::Null => "null",
        Node::Bool(_) => "boolean",
        Node::Number(_) => "number",
        Node::Text(_) => "string",
        Node::Array(_) => "array",
        Node::Object(_) => "object",
    }
}

/// The array of `values`.
fn array(values: &[Value]) -> Result<Value, ExprEvaluationError> {
    let all = values.iter().map(Json::of).collect::<Option<Vec<_>>>();
    let all = all.ok_or(INVALID)?;
    let whole = Json::array(all.iter().map(Json::root));
    whole.map(Value::Json).map_err(|_| INVALID)
}

/// The object of `pairs`, each an array of a key and a value.
fn paired(pairs: &[Value]) -> Result<Value, ExprEvaluationError> {
    let mut values = Vec::new();
    for pair in pairs {
        let Value::Json(pair) = pair else {
            return Err(INVALID);
        };
        let part = |place| pair.root().item(place).map(kept).ok_or(INVALID);
        values.extend([part(0)?, part(1)?]);
    }
    built(&values)
}

/// The object of `values`, each key before its value.
fn built(values: &[Value]) -> Result<Value, ExprEvaluationError> {
    let (pairs, rest) = values.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(INVALID);
    }
    let field = |[key, value]: &[Value; 2]| {
        let Value::Text(key) = shown(Json::of(key)?.root()) else {
            return None;
        };
        Some((key, Json::of(value)?))
    };
    let fields = pairs.iter().map(field).collect::<Option<Vec<_>>>();
    let fields = fields.ok_or(INVALID)?;
    let fields = fields
        .iter()
        .map(|(key, value)| (key.as_str(), value.root()));
    let whole = Json::object(fields);
    whole.map(Value::Json).map_err(|_| INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use leaph_gql::json::JsonFunction as F;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn list(texts: &[&str]) -> Value {
        Value::List(texts.iter().map(|entry| text(entry)).collect())
    }

    fn shown(function: F, arguments: &[Value]) -> String {
        match eval_json_function(function, arguments.to_vec()) {
            Ok(Value::Null) => "NULL".to_owned(),
            Ok(value) => value.to_string(),
            Err(_) => "invalid".to_owned(),
        }
    }

    #[test]
    fn a_part_is_a_document_or_a_text() {
        let whole = text(r#"{"a": {"b": ["x", null, 1.50]}, "0": 7}"#);
        for (path, part, spelt) in [
            (&["a", "b", "0"][..], r#""x""#, "x"),
            (&["a", "b", "-1"], "1.5", "1.5"),
            (&["a", "b", "1"], "null", "NULL"),
            (&["a", "b", "3"], "NULL", "NULL"),
            (&["a", "b", "x"], "NULL", "NULL"),
            (&["a", "b", "0", "c"], "NULL", "NULL"),
            (&["0"], "7", "7"),
            (
                &["a"],
                r#"{"b": ["x", null, 1.5]}"#,
                r#"{"b": ["x", null, 1.5]}"#,
            ),
        ] {
            let arguments = [whole.clone(), list(path)];
            assert_eq!(shown(F::Extract, &arguments), part, "{path:?}");
            assert_eq!(shown(F::ExtractText, &arguments), spelt, "{path:?}");
            let mut arguments = vec![whole.clone()];
            arguments.extend(path.iter().map(|part| text(part)));
            assert_eq!(shown(F::Extract, &arguments), part, "{path:?}");
        }
        assert_eq!(shown(F::Get, &[whole.clone(), text("0")]), "7");
        assert_eq!(shown(F::GetText, &[whole.clone(), Value::Int32(0)]), "NULL");
        assert_eq!(shown(F::GetText, &[whole.clone(), Value::Null]), "NULL");
        assert_eq!(
            shown(F::Get, &[text("[1, \"a\"]"), Value::Int64(-1)]),
            "\"a\""
        );
        assert_eq!(
            shown(F::GetText, &[text("[1, \"a\"]"), Value::Uint8(1)]),
            "a"
        );
        assert_eq!(shown(F::Get, &[text("[1]"), text("0")]), "NULL");
        assert_eq!(
            shown(F::Get, &[whole.clone(), Value::Bool(true)]),
            "invalid"
        );
        assert_eq!(shown(F::Get, &[whole]), "invalid");
        assert_eq!(shown(F::Get, &[text("{"), text("a")]), "invalid");
    }

    #[test]
    fn a_document_has_what_another_has() {
        for (whole, other, has) in [
            (r#"{"a": 1, "b": 2}"#, r#"{"b": 2}"#, true),
            (r#"{"a": 1, "b": 2}"#, r#"{"b": 1}"#, false),
            (r#"{"a": 1}"#, "{}", true),
            (r#"{"a": {"b": 1, "c": 2}}"#, r#"{"a": {"c": 2.0}}"#, true),
            (r#"{"a": {"b": 1}}"#, r#"{"b": 1}"#, false),
            ("[1, 2, 3]", "[3, 1, 1]", true),
            ("[1, 2, 3]", "[4]", false),
            ("[1, 2, [1, 3]]", "[1, 3]", false),
            ("[1, 2, [1, 3]]", "[[1, 3]]", true),
            ("[1, 2]", "2", true),
            ("[[1]]", "[1]", false),
            ("[[1, 2]]", "[1]", false),
            ("1", "[1]", false),
            ("[{\"a\": 1, \"b\": 2}]", "[{\"a\": 1}]", true),
            ("[{\"a\": 1}]", "{\"a\": 1}", false),
            ("null", "null", true),
        ] {
            let has = has.to_string().to_uppercase();
            let is = shown(F::Contains, &[text(whole), text(other)]);
            assert_eq!(is.to_uppercase(), has, "{whole} @> {other}");
            let is = shown(F::Contained, &[text(other), text(whole)]);
            assert_eq!(is.to_uppercase(), has, "{other} <@ {whole}");
        }
        let truth = |function, whole: &str, keys: Value| {
            eval_json_function(function, vec![text(whole), keys])
        };
        let (yes, no) = (Ok(Value::Bool(true)), Ok(Value::Bool(false)));
        for whole in [r#"{"a": null}"#, r#"["b", "a"]"#, r#""a""#] {
            assert_eq!(truth(F::Exists, whole, text("a")), yes, "{whole}");
            assert_eq!(truth(F::Exists, whole, text("c")), no, "{whole}");
            assert_eq!(truth(F::ExistsAny, whole, list(&["c", "a"])), yes);
            assert_eq!(truth(F::ExistsAny, whole, list(&["c"])), no);
            assert_eq!(truth(F::ExistsAll, whole, list(&["c", "a"])), no);
            assert_eq!(truth(F::ExistsAll, whole, list(&["a"])), yes);
        }
        assert_eq!(truth(F::Exists, "1", text("1")), no);
        assert_eq!(truth(F::Exists, "[1]", Value::Int64(1)), Err(INVALID));
    }

    #[test]
    fn documents_are_put_together_and_taken_apart() {
        for (one, other, both) in [
            (
                r#"{"a": 1, "b": 2}"#,
                r#"{"b": 3, "c": 4}"#,
                r#"{"a": 1, "b": 3, "c": 4}"#,
            ),
            ("[1]", "[2, [3]]", "[1, 2, [3]]"),
            ("[1]", "{\"a\": 1}", "[1, {\"a\": 1}]"),
            ("1", "\"a\"", "[1, \"a\"]"),
        ] {
            assert_eq!(shown(F::Concat, &[text(one), text(other)]), both, "{one}");
        }
        for (whole, what, rest) in [
            (r#"{"a": 1, "b": 2}"#, text("a"), r#"{"b": 2}"#),
            (r#"{"a": 1, "b": 2}"#, list(&["a", "c", "b"]), "{}"),
            (r#"{"a": 1}"#, Value::Int32(0), "invalid"),
            (r#"["a", 1, "a", "b"]"#, text("a"), r#"[1, "b"]"#),
            ("[1, 2, 3]", Value::Int32(1), "[1, 3]"),
            ("[1, 2, 3]", Value::Int32(-3), "[2, 3]"),
            ("[1, 2, 3]", Value::Int32(3), "[1, 2, 3]"),
            ("[1, 2, 3]", Value::Int32(-4), "[1, 2, 3]"),
            ("1", text("a"), "invalid"),
            ("[1]", list(&[]), "[1]"),
            ("[1]", Value::List(vec![Value::Int32(0)]), "invalid"),
        ] {
            assert_eq!(
                shown(F::Delete, &[text(whole), what.clone()]),
                rest,
                "{whole} - {what}"
            );
        }
        for (whole, path, rest) in [
            (
                r#"{"a": [1, {"b": 2, "c": 3}]}"#,
                &["a", "1", "b"][..],
                r#"{"a": [1, {"c": 3}]}"#,
            ),
            (r#"{"a": [1, 2]}"#, &["a", "-1"], r#"{"a": [1]}"#),
            (r#"{"a": [1, 2]}"#, &["a", "2"], r#"{"a": [1, 2]}"#),
            (r#"{"a": [1, 2]}"#, &["a", "b"], "invalid"),
            (r#"{"a": 1}"#, &["b", "c"], r#"{"a": 1}"#),
            (r#"{"a": 1}"#, &["a", "c"], r#"{"a": 1}"#),
            (r#"{"a": 1}"#, &[], r#"{"a": 1}"#),
        ] {
            assert_eq!(
                shown(F::DeletePath, &[text(whole), list(path)]),
                rest,
                "{whole} #- {path:?}"
            );
        }
    }

    #[test]
    fn a_value_is_set_at_the_end_of_a_path() {
        for (whole, path, made, left) in [
            (
                r#"{"a": [1, 2]}"#,
                &["a", "0"][..],
                r#"{"a": [9, 2]}"#,
                r#"{"a": [9, 2]}"#,
            ),
            (
                r#"{"a": [1, 2]}"#,
                &["a", "5"],
                r#"{"a": [1, 2, 9]}"#,
                r#"{"a": [1, 2]}"#,
            ),
            (
                r#"{"a": [1, 2]}"#,
                &["a", "-5"],
                r#"{"a": [9, 1, 2]}"#,
                r#"{"a": [1, 2]}"#,
            ),
            (r#"{"a": 1}"#, &["b"], r#"{"a": 1, "b": 9}"#, r#"{"a": 1}"#),
            (r#"{"a": 1}"#, &["b", "c"], r#"{"a": 1}"#, r#"{"a": 1}"#),
            (r#"{"a": 1}"#, &["a", "c"], r#"{"a": 1}"#, r#"{"a": 1}"#),
            (
                r#"{"a": {}}"#,
                &["a", "c"],
                r#"{"a": {"c": 9}}"#,
                r#"{"a": {}}"#,
            ),
            ("[1]", &["x"], "invalid", "invalid"),
        ] {
            let mut arguments = vec![text(whole), list(path), Value::Int32(9)];
            assert_eq!(shown(F::Set, &arguments), made, "{path:?}");
            arguments.push(Value::Bool(true));
            assert_eq!(shown(F::Set, &arguments), made, "{path:?}");
            *arguments.last_mut().expect("an argument") = Value::Bool(false);
            assert_eq!(shown(F::Set, &arguments), left, "{path:?}");
        }
    }

    #[test]
    fn documents_are_built_of_other_values() {
        let day = Value::Date(18_263);
        let all = [
            Value::Null,
            text("a"),
            Value::Float64(0.1),
            day,
            list(&["b"]),
        ];
        let whole = r#"[null, "a", 0.1, "2020-01-02", ["b"]]"#;
        assert_eq!(shown(F::BuildArray, &all), whole);
        assert_eq!(shown(F::ToJson, &[Value::List(all.to_vec())]), whole);
        assert_eq!(shown(F::Aggregated, &[Value::List(all.to_vec())]), whole);
        assert_eq!(shown(F::Aggregated, &[Value::List(Vec::new())]), "NULL");
        assert_eq!(shown(F::OrNull, &[Value::Null]), "null");
        let pair = |key: Value, value: Value| {
            eval_json_function(F::BuildArray, vec![key, value]).expect("a pair")
        };
        let pairs = |all| shown(F::AggregatedPairs, &[Value::List(all)]);
        assert_eq!(pairs(Vec::new()), "NULL");
        let all = vec![
            pair(text("a"), Value::Null),
            pair(Value::Int32(1), text("b")),
        ];
        assert_eq!(pairs(all), r#"{"1": "b", "a": null}"#);
        assert_eq!(pairs(vec![pair(Value::Null, Value::Null)]), "invalid");
        assert_eq!(pairs(vec![text("a")]), "invalid");
        assert_eq!(shown(F::ToJson, &[Value::Null]), "NULL");
        assert_eq!(shown(F::ToJson, &[Value::Float64(f64::NAN)]), "invalid");
        let fields = [text("a"), Value::Null, Value::Int32(1), Value::Bool(true)];
        assert_eq!(shown(F::BuildObject, &fields), r#"{"1": true, "a": null}"#);
        assert_eq!(shown(F::BuildObject, &fields[..3]), "invalid");
        assert_eq!(
            shown(F::BuildObject, &[Value::Null, Value::Null]),
            "invalid"
        );
        assert_eq!(shown(F::BuildObject, &[]), "{}");
        for (whole, kind) in [
            ("null", "null"),
            ("true", "boolean"),
            ("1", "number"),
            ("\"a\"", "string"),
            ("[]", "array"),
            ("{}", "object"),
        ] {
            assert_eq!(shown(F::TypeOf, &[text(whole)]), kind);
        }
        let length = eval_json_function(F::ArrayLength, vec![text("[1, [2, 3]]")]);
        assert_eq!(length, Ok(Value::Int32(2)));
        assert_eq!(shown(F::ArrayLength, &[text("{}")]), "invalid");
        assert_eq!(shown(F::TypeOf, &[text("1"), text("1")]), "invalid");
    }
}
