//! What the functions of JSON documents give, by the rules of PostgreSQL's `jsonb`.

#![expect(
    clippy::wildcard_enum_match_arm,
    reason = "a value of any kind that a rule does not name is refused or made a document"
)]

mod asked;
mod assigned;
mod path;

use leaph_gql::Value;
use leaph_gql::json::JsonFunction;
use leaph_gql::spelling::IntervalStyle;
use leaph_gql::value::json::{Absent, Beside, Json, JsonRef, Node};

pub(crate) use self::asked::eval_asked;
use self::path::{Faults, Path, Walk};
use crate::cast::eval_cast_expr;
use crate::postgres::each;
use crate::scalar::ExprEvaluationError;

/// An operand of a kind that the function does not take.
const INVALID: ExprEvaluationError = ExprEvaluationError::InvalidValue;

/// What `function` makes of `arguments`.
///
/// Where a document is wanted, a text is one that spells it, and any other value is what
/// [`Json::of`] makes of it, but for an interval, which is as PostgreSQL writes it. A null makes
/// everything a NULL but what a document is built of.
///
/// # Errors
///
/// [`ExprEvaluationError::InvalidValue`] where there are too few or too many arguments, or one is
/// of a kind that the function does not take.
pub fn eval_json_function(
    function: JsonFunction,
    arguments: Vec<Value>,
) -> Result<Value, ExprEvaluationError> {
    let arguments = arguments
        .into_iter()
        .map(|value| each(value, &|value| Ok(spelt(value))));
    let arguments = arguments.collect::<Result<Vec<_>, _>>()?;
    match function {
        JsonFunction::BuildObject => return built(&arguments),
        JsonFunction::BuildArray => return array(&arguments),
        JsonFunction::BuildFullArray => {
            let full: Vec<_> = arguments
                .into_iter()
                .filter(|value| !is_null(value))
                .collect();
            return array(&full);
        }
        JsonFunction::Assigned => {
            return match arguments.as_slice() {
                [whole, value, places @ ..] => assigned::assigned(whole, value, places),
                _ => Err(INVALID),
            };
        }
        JsonFunction::BuildFullObject => return built(&without_empty(&arguments)),
        JsonFunction::OrNull => {
            let [value] = <[_; 1]>::try_from(arguments).map_err(|_| INVALID)?;
            return Json::of(&value).map(Value::Json).ok_or(INVALID);
        }
        _ if arguments.contains(&Value::Null) => return Ok(Value::Null),
        JsonFunction::Found | JsonFunction::Value | JsonFunction::Query => {
            return eval_asked(function, arguments, &eval_cast_expr);
        }
        JsonFunction::ToJson => {
            let [value] = <[_; 1]>::try_from(arguments).map_err(|_| INVALID)?;
            return Json::of(&value).map(Value::Json).ok_or(INVALID);
        }
        JsonFunction::OfTexts => return of_texts(&arguments),
        JsonFunction::IsDocument => return is_document(&arguments).map(Value::Bool),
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
        JsonFunction::Extract => at(whole, others)?.map_or(Value::Null, kept),
        JsonFunction::ExtractText => at(whole, others)?.map_or(Value::Null, shown),
        JsonFunction::Contains => Value::Bool(whole.contains(other_document()?.root())),
        JsonFunction::Contained => Value::Bool(other_document()?.root().contains(whole)),
        JsonFunction::Exists => match other()? {
            Value::Text(key) => Value::Bool(whole.has_key(key)),
            _ => return Err(INVALID),
        },
        JsonFunction::ExistsAny => Value::Bool(
            keys(others)?
                .into_iter()
                .flatten()
                .any(|key| whole.has_key(key)),
        ),
        JsonFunction::ExistsAll => Value::Bool(
            keys(others)?
                .into_iter()
                .flatten()
                .all(|key| whole.has_key(key)),
        ),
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
        JsonFunction::Insert => Value::Json(inserted(whole, others)?),
        JsonFunction::WithoutNulls if others.is_empty() => {
            Value::Json(whole.without_nulls().map_err(|_| INVALID)?)
        }
        JsonFunction::Pretty if others.is_empty() => Value::Text(whole.pretty().to_string()),
        JsonFunction::TypeOf if others.is_empty() => Value::Text(kind(whole).to_owned()),
        JsonFunction::ArrayLength if others.is_empty() => match whole.node() {
            Node::Array(items) => {
                let count = i32::try_from(items.count());
                Value::Int32(count.map_err(|_| ExprEvaluationError::NumericOverflow)?)
            }
            _ => return Err(INVALID),
        },
        JsonFunction::Elements
        | JsonFunction::ElementTexts
        | JsonFunction::Records
        | JsonFunction::Keys
        | JsonFunction::Fields
        | JsonFunction::FieldTexts
        | JsonFunction::Record
            if others.is_empty() =>
        {
            Value::List(rows(function, whole)?)
        }
        JsonFunction::FieldEntries => part(whole, other()?)?.map_or(Value::Null, entries),
        JsonFunction::PathExists
        | JsonFunction::PathFinds
        | JsonFunction::PathMatch
        | JsonFunction::PathSays
        | JsonFunction::PathQuery
        | JsonFunction::PathArray
        | JsonFunction::PathFirst => walked(function, whole, others)?,
        JsonFunction::TypeOf
        | JsonFunction::Elements
        | JsonFunction::ElementTexts
        | JsonFunction::Keys
        | JsonFunction::Fields
        | JsonFunction::FieldTexts
        | JsonFunction::Record
        | JsonFunction::Records
        | JsonFunction::ArrayLength
        | JsonFunction::BuildObject
        | JsonFunction::BuildArray
        | JsonFunction::ToJson
        | JsonFunction::Aggregated
        | JsonFunction::AggregatedPairs
        | JsonFunction::OrNull
        | JsonFunction::Pretty
        | JsonFunction::WithoutNulls
        | JsonFunction::OfTexts
        | JsonFunction::Assigned
        | JsonFunction::BuildFullArray
        | JsonFunction::BuildFullObject
        | JsonFunction::IsDocument
        | JsonFunction::Found
        | JsonFunction::Value
        | JsonFunction::Query => return Err(INVALID),
    })
}

/// `value`, as its text if it is an interval.
fn spelt(value: Value) -> Value {
    match value {
        Value::Duration(months, nanos) => Value::Text(IntervalStyle::Postgres.write(months, nanos)),
        value => value,
    }
}

/// What `function` makes of what a path finds in `whole`. `others` are the path, the object of the
/// values that its names stand for, and whether to pass over that it does not fit.
fn walked(
    function: JsonFunction,
    whole: JsonRef<'_>,
    others: &[Value],
) -> Result<Value, ExprEvaluationError> {
    let is_operator = matches!(function, JsonFunction::PathFinds | JsonFunction::PathSays);
    let (path, variables, faults) = match others {
        [Value::Text(path)] if is_operator => (path, None, Faults::Silent),
        [Value::Text(path)] => (path, None, Faults::Told),
        [Value::Text(path), variables] => (path, Some(variables), Faults::Told),
        [Value::Text(path), variables, Value::Bool(is_silent)] => {
            let faults = if *is_silent {
                Faults::Silent
            } else {
                Faults::Told
            };
            (path, Some(variables), faults)
        }
        _ => return Err(INVALID),
    };
    let variables = variables.cloned().map(document).transpose()?;
    let variables = variables.as_ref().map(Json::root);
    if variables.is_some_and(|all| !matches!(all.node(), Node::Object(_))) {
        return Err(INVALID);
    }
    let path = Path::of(path)?;
    let walk = Walk::new(&path, whole, variables);
    if matches!(function, JsonFunction::PathExists | JsonFunction::PathFinds) {
        return Ok(walk.any(faults)?.map_or(Value::Null, Value::Bool));
    }
    let found = walk.all(faults)?;
    Ok(match function {
        JsonFunction::PathQuery => Value::List(found.into_iter().map(Value::Json).collect()),
        JsonFunction::PathFirst => found.into_iter().next().map_or(Value::Null, Value::Json),
        JsonFunction::PathArray => {
            let array = Json::array(found.iter().map(Json::root));
            Value::Json(array.map_err(|_| INVALID)?)
        }
        _ => match found.as_slice() {
            [one] if matches!(one.root().node(), Node::Null) => Value::Null,
            [one] if let Node::Bool(is_so) = one.root().node() => Value::Bool(is_so),
            _ if faults == Faults::Silent => Value::Null,
            _ => return Err(INVALID),
        },
    })
}

/// What `function` gives a row for each of in `whole`: the values of an array, or the fields of an
/// object.
fn rows(function: JsonFunction, whole: JsonRef<'_>) -> Result<Vec<Value>, ExprEvaluationError> {
    Ok(match function {
        JsonFunction::Elements | JsonFunction::ElementTexts | JsonFunction::Records => {
            let Node::Array(items) = whole.node() else {
                return Err(INVALID);
            };
            let entry = |item: JsonRef<'_>| match function {
                JsonFunction::ElementTexts => Ok(shown(item)),
                JsonFunction::Records if !matches!(item.node(), Node::Object(_)) => Err(INVALID),
                _ => Ok(kept(item)),
            };
            items.map(entry).collect::<Result<_, _>>()?
        }
        JsonFunction::Keys | JsonFunction::Fields | JsonFunction::FieldTexts => {
            let Node::Object(fields) = whole.node() else {
                return Err(INVALID);
            };
            let entry = |(key, value): (&str, JsonRef<'_>)| {
                let key = Value::Text(key.to_owned());
                let value = match function {
                    JsonFunction::Keys => return key,
                    JsonFunction::FieldTexts => shown(value),
                    _ => kept(value),
                };
                Value::Record(vec![("key".to_owned(), key), ("value".to_owned(), value)])
            };
            fields.map(entry).collect()
        }
        JsonFunction::Record => match whole.node() {
            Node::Object(_) => vec![kept(whole)],
            _ => return Err(INVALID),
        },
        _ => return Err(INVALID),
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

/// `part` as a text, or as a list of what [`entries`] makes of each value if it is an array.
fn entries(part: JsonRef<'_>) -> Value {
    match part.node() {
        Node::Array(items) => Value::List(items.map(entries).collect()),
        _ => shown(part),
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
    let texts = keys(values)?.into_iter();
    texts.map(|text| text.ok_or(INVALID)).collect()
}

/// The same, of which some may be NULL.
fn keys(values: &[Value]) -> Result<Vec<Option<&str>>, ExprEvaluationError> {
    let all = match values {
        [Value::List(all)] => all,
        all => all,
    };
    let keys = all.iter().map(|value| match value {
        Value::Text(text) => Ok(Some(text.as_str())),
        Value::Null => Ok(None),
        _ => Err(INVALID),
    });
    keys.collect()
}

/// What `whole` has at `path`: nothing where a part of that is NULL.
fn at<'a>(whole: JsonRef<'a>, path: &[Value]) -> Result<Option<JsonRef<'a>>, ExprEvaluationError> {
    let path: Option<Vec<&str>> = keys(path)?.into_iter().collect();
    Ok(path.and_then(|path| whole.at(path)))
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

/// `jsonb_insert(whole, path, value [, whether after what is there])`
fn inserted(whole: JsonRef<'_>, others: &[Value]) -> Result<Json, ExprEvaluationError> {
    let (path, value, beside) = match others {
        [path, value] | [path, value, Value::Bool(false)] => (path, value, Beside::Before),
        [path, value, Value::Bool(true)] => (path, value, Beside::After),
        _ => return Err(INVALID),
    };
    let value = document(value.clone())?;
    let path = texts(std::slice::from_ref(path))?;
    let whole = whole.insert(&path, value.root(), beside);
    whole.map_err(|_| INVALID)
}

fn is_null(value: &Value) -> bool {
    *value == Value::Null
}

/// The keys and the values in `values`, but for those whose value is a NULL.
fn without_empty(values: &[Value]) -> Vec<Value> {
    let pairs = values.chunks(2);
    let full = pairs.filter(|pair| !pair.get(1).is_some_and(is_null));
    full.flatten().cloned().collect()
}

/// The object of the texts in `arguments`: an array of keys and values one after the other or
/// two by two, or one of the keys and one of the values.
fn of_texts(arguments: &[Value]) -> Result<Value, ExprEvaluationError> {
    match arguments {
        [Value::List(all)] if all.iter().any(|entry| matches!(entry, Value::List(_))) => {
            paired(all)
        }
        [Value::List(all)] => built(all),
        [Value::List(keys), Value::List(values)] if keys.len() == values.len() => {
            let both = keys.iter().zip(values);
            let both: Vec<_> = both
                .flat_map(|(key, value)| [key, value])
                .cloned()
                .collect();
            built(&both)
        }
        _ => Err(INVALID),
    }
}

/// Whether the first of `arguments` is a document, or spells one, of the kind that the second
/// names, or of any.
fn is_document(arguments: &[Value]) -> Result<bool, ExprEvaluationError> {
    let (value, wanted) = match arguments {
        [value] => (value, None),
        [value, Value::Text(wanted)] => (value, Some(wanted.as_str())),
        _ => return Err(INVALID),
    };
    if !matches!(value, Value::Json(_) | Value::Text(_)) {
        return Err(INVALID);
    }
    let Ok(whole) = document(value.clone()) else {
        return Ok(false);
    };
    Ok(match (wanted, kind(whole.root())) {
        (None, _) => true,
        (Some("scalar"), kind) => !["array", "object"].contains(&kind),
        (Some(wanted), kind) => wanted == kind,
    })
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
        match pair {
            Value::List(pair) if pair.len() == 2 => values.extend(pair.iter().cloned()),
            Value::Json(pair) => {
                let part = |place| pair.root().item(place).map(kept).ok_or(INVALID);
                values.extend([part(0)?, part(1)?]);
            }
            _ => return Err(INVALID),
        }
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
        for path in [vec![Value::Null], vec![text("0"), Value::Null]] {
            let arguments = [whole.clone(), Value::List(path)];
            assert_eq!(shown(F::Extract, &arguments), "NULL");
            assert_eq!(shown(F::ExtractText, &arguments), "NULL");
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
            for (key, is_there) in [("a", &yes), ("c", &no)] {
                // A key that is NULL is none.
                let keys = || Value::List(vec![Value::Null, text(key)]);
                assert_eq!(truth(F::ExistsAny, whole, keys()), *is_there, "{key}");
                assert_eq!(truth(F::ExistsAll, whole, keys()), *is_there, "{key}");
            }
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
        let span = Value::Record(vec![("a".to_owned(), Value::Duration(-1, 1_000_000_000))]);
        let spelt = r#"[{"a": "-1 mons +00:00:01"}]"#;
        assert_eq!(shown(F::ToJson, &[Value::List(vec![span])]), spelt);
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

    #[test]
    fn a_document_gives_lists() {
        let of = |function, whole: &str| shown(function, &[text(whole)]);
        let array = r#"[1, "a", null, {"b": [2]}]"#;
        assert_eq!(of(F::Elements, array), r#"[1, "a", null, {"b": [2]}]"#);
        let texts = eval_json_function(F::ElementTexts, vec![text(array)]);
        let spelt = [text("1"), text("a"), Value::Null, text(r#"{"b": [2]}"#)];
        assert_eq!(texts, Ok(Value::List(spelt.to_vec())));
        let keys = eval_json_function(F::Keys, vec![text(r#"{"bb": 1, "a": 2}"#)]);
        assert_eq!(keys, Ok(list(&["a", "bb"])));
        let field = |value: Value| {
            let value = ("value".to_owned(), value);
            Value::Record(vec![("key".to_owned(), text("a")), value])
        };
        let null = Json::null();
        for (function, whole, value) in [
            (F::Fields, r#"{"a": null}"#, Value::Json(null)),
            (F::FieldTexts, r#"{"a": null}"#, Value::Null),
            (F::FieldTexts, r#"{"a": "x"}"#, text("x")),
        ] {
            let fields = eval_json_function(function, vec![text(whole)]);
            assert_eq!(fields, Ok(Value::List(vec![field(value)])));
        }
        assert_eq!(of(F::Record, r#"{"a": 1}"#), r#"[{"a": 1}]"#);
        assert_eq!(of(F::Records, r#"[{"a": 1}, {}]"#), r#"[{"a": 1}, {}]"#);
        for (function, whole) in [
            (F::Elements, "{}"),
            (F::ElementTexts, "1"),
            (F::Keys, "[]"),
            (F::Fields, "[]"),
            (F::FieldTexts, "1"),
            (F::Record, "[]"),
            (F::Records, "{}"),
            (F::Records, "[1]"),
            (F::Records, "[null]"),
        ] {
            assert_eq!(of(function, whole), "invalid", "{function:?}");
            assert_eq!(shown(function, &[Value::Null]), "NULL");
            let two = [text("[]"), text("[]")];
            assert_eq!(shown(function, &two), "invalid", "{function:?}");
        }
    }

    #[test]
    fn a_field_of_a_record_is_a_text_or_a_list_of_such() {
        let whole = r#"{"a": [[1, null], ["x"]], "b": "{1,2}", "c": null}"#;
        let of = |key| eval_json_function(F::FieldEntries, vec![text(whole), text(key)]);
        let first = Value::List(vec![text("1"), Value::Null]);
        assert_eq!(of("a"), Ok(Value::List(vec![first, list(&["x"])])));
        assert_eq!(of("b"), Ok(text("{1,2}")));
        assert_eq!(of("c"), Ok(Value::Null));
        assert_eq!(of("d"), Ok(Value::Null));
    }

    #[test]
    fn a_value_is_put_beside_another() {
        // The answers are those of PostgreSQL 16.
        for (path, after, made) in [
            (&["a", "0"][..], false, r#"{"a": [9, 1, 2]}"#),
            (&["a", "0"], true, r#"{"a": [1, 9, 2]}"#),
            (&["a", "-1"], true, r#"{"a": [1, 2, 9]}"#),
            (&["a", "-1"], false, r#"{"a": [1, 9, 2]}"#),
            (&["a", "7"], false, r#"{"a": [1, 2, 9]}"#),
            (&["a", "-7"], false, r#"{"a": [9, 1, 2]}"#),
            (&["b"], false, r#"{"a": [1, 2], "b": 9}"#),
            (&["b", "c"], false, r#"{"a": [1, 2]}"#),
            (&[], false, r#"{"a": [1, 2]}"#),
            (&["a"], false, "invalid"),
            (&["a", "x"], false, "invalid"),
        ] {
            let mut given = vec![text(r#"{"a": [1, 2]}"#), list(path), text("9")];
            if !after {
                assert_eq!(shown(F::Insert, &given), made, "{path:?}");
            }
            given.push(Value::Bool(after));
            assert_eq!(shown(F::Insert, &given), made, "{path:?} {after}");
        }
        assert_eq!(shown(F::Insert, &[text("[1]"), list(&["0"])]), "invalid");
    }

    #[test]
    fn a_document_loses_its_nulls_and_is_laid_out() {
        let whole = text(r#"[null, {"a": null, "b": [null, {"c": null}]}]"#);
        let rest = r#"[null, {"b": [null, {}]}]"#;
        assert_eq!(shown(F::WithoutNulls, &[whole]), rest);
        assert_eq!(shown(F::WithoutNulls, &[text("null")]), "null");
        let laid = "{\n    \"a\": [\n        1,\n        {\n        }\n    ],\n    \"b\": \"x\"\n}";
        let whole = text(r#"{"a": [1, {}], "b": "x"}"#);
        assert_eq!(shown(F::Pretty, std::slice::from_ref(&whole)), laid);
        for function in [F::Pretty, F::WithoutNulls] {
            assert_eq!(shown(function, &[whole.clone(), text("a")]), "invalid");
        }
    }

    #[test]
    fn a_document_is_built_of_texts_or_of_what_is_there() {
        let pair = |key, value| Value::List(vec![text(key), text(value)]);
        let pairs = Value::List(vec![pair("a", "1"), pair("b", "2")]);
        let (keys, values) = (list(&["a", "b"]), list(&["1", "2"]));
        let made = r#"{"a": "1", "b": "2"}"#;
        assert_eq!(shown(F::OfTexts, &[list(&["a", "1", "b", "2"])]), made);
        assert_eq!(shown(F::OfTexts, &[pairs]), made);
        assert_eq!(shown(F::OfTexts, &[keys.clone(), values]), made);
        assert_eq!(shown(F::OfTexts, &[list(&[])]), "{}");
        let odd = Value::List(vec![list(&["a", "1", "2"])]);
        for given in [
            vec![odd],
            vec![keys.clone(), list(&["1"])],
            vec![list(&["a"])],
        ] {
            assert_eq!(shown(F::OfTexts, &given), "invalid", "{given:?}");
        }

        let (one, null) = (Value::Int64(1), Value::Null);
        let given = [one.clone(), null.clone(), text("x")];
        assert_eq!(shown(F::BuildFullArray, &given), r#"[1, "x"]"#);
        let given = [text("a"), one, text("b"), null.clone()];
        assert_eq!(shown(F::BuildFullObject, &given), r#"{"a": 1}"#);
        assert_eq!(
            shown(F::BuildFullObject, &[null.clone(), text("b")]),
            "invalid"
        );
        assert_eq!(shown(F::BuildFullObject, &[text("a")]), "invalid");
    }

    #[test]
    fn a_text_spells_a_document_of_a_kind() {
        for (spelt, kinds) in [
            ("1", &["scalar"][..]),
            ("null", &["scalar"]),
            ("[1]", &["array"]),
            ("{}", &["object"]),
        ] {
            assert_eq!(shown(F::IsDocument, &[text(spelt)]), "true", "{spelt}");
            for kind in ["scalar", "array", "object"] {
                let is_one = if kinds.contains(&kind) {
                    "true"
                } else {
                    "false"
                };
                let given = [text(spelt), text(kind)];
                assert_eq!(shown(F::IsDocument, &given), is_one, "{spelt} {kind}");
            }
        }
        for spelt in ["", "{", "x"] {
            assert_eq!(shown(F::IsDocument, &[text(spelt)]), "false", "{spelt}");
        }
        assert_eq!(shown(F::IsDocument, &[Value::Json(Json::null())]), "true");
        assert_eq!(shown(F::IsDocument, &[Value::Null]), "NULL");
        assert_eq!(shown(F::IsDocument, &[Value::Int64(5)]), "invalid");
        let given = [text("1"), text("scalar"), text("x")];
        assert_eq!(shown(F::IsDocument, &given), "invalid");
    }
}
