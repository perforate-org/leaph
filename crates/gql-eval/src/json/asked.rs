//! What `JSON_EXISTS`, `JSON_VALUE` and `JSON_QUERY` make of what a path finds in a document, by
//! the rules of PostgreSQL.

use leaph_gql::Value;
use leaph_gql::ast::ValueType;
use leaph_gql::json::JsonFunction;
use leaph_gql::parser::parse_value_type;
use leaph_gql::value::json::{Json, JsonRef, Node};

use super::path::{Faults, Path, Walk};
use super::{INVALID, document};
use crate::scalar::ExprEvaluationError;

/// What casts a value to a type.
type Cast<'c> = &'c dyn Fn(Value, &ValueType) -> Result<Value, ExprEvaluationError>;

/// Why a function has not the value that it is asked for.
enum Lack {
    /// The path finds nothing.
    Empty,
    /// The path does not fit the document, or what it finds is no such value.
    Fault,
}

/// When what is found is put in an array.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wrapped {
    Always,
    Several,
    Never,
}

/// What becomes of the quotes of a string.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quotes {
    Kept,
    Omitted,
}

/// What `function`, which is one of these, makes of `arguments`, where `cast` casts to the type
/// that they say. They are as [`JsonFunction`] has them.
pub(crate) fn eval_asked(
    function: JsonFunction,
    arguments: Vec<Value>,
    cast: Cast<'_>,
) -> Result<Value, ExprEvaluationError> {
    if arguments.contains(&Value::Null) {
        return Ok(Value::Null);
    }
    let mut arguments = arguments.into_iter();
    let whole = document(arguments.next().ok_or(INVALID)?)?;
    let path = text(arguments.next())?;
    let path = Path::of(&path)?;
    let variables = document(arguments.next().ok_or(INVALID)?)?;
    if !matches!(variables.root().node(), Node::Object(_)) {
        return Err(INVALID);
    }
    let walk = Walk::new(&path, whole.root(), Some(variables.root()));
    if function == JsonFunction::Found {
        let is_found = walk.any(Faults::Silent)?.map(Value::Bool);
        return is_found.map_or_else(|| instead(arguments.next()), Ok);
    }
    let target = target(&text(arguments.next())?)?;
    let on_empty = arguments.next();
    let on_fault = arguments.next();
    let found = match (function, arguments.next(), arguments.next()) {
        (JsonFunction::Value, None, None) => {
            let found = walk.whole()?;
            scalar(found, &target, cast)
        }
        (JsonFunction::Query, wrapped @ Some(_), quotes @ Some(_)) => {
            let wrapped = match text(wrapped)?.as_str() {
                "always" => Wrapped::Always,
                "several" => Wrapped::Several,
                "never" => Wrapped::Never,
                _ => return Err(INVALID),
            };
            let quotes = match text(quotes)?.as_str() {
                "keep" => Quotes::Kept,
                "omit" => Quotes::Omitted,
                _ => return Err(INVALID),
            };
            let found = walk.whole()?;
            alone(found, wrapped).and_then(|part| part_as(&part, quotes, &target, cast))
        }
        _ => return Err(INVALID),
    };
    match found {
        Ok(value) => Ok(value),
        Err(Lack::Empty) => instead(on_empty),
        Err(Lack::Fault) => instead(on_fault),
    }
}

/// The text that `argument` is.
fn text(argument: Option<Value>) -> Result<String, ExprEvaluationError> {
    match argument {
        Some(Value::Text(text)) => Ok(text),
        _ => Err(INVALID),
    }
}

/// The type that is spelled `name`.
fn target(name: &str) -> Result<ValueType, ExprEvaluationError> {
    match name {
        // GQL has no spelling for one of months and seconds both.
        "interval" => Ok(ValueType::Duration),
        "JSON" => Ok(ValueType::Json),
        _ => parse_value_type(name).map_err(|_| INVALID),
    }
}

/// The only entry of the list `argument`; without one what it is for is an error.
fn instead(argument: Option<Value>) -> Result<Value, ExprEvaluationError> {
    match argument {
        Some(Value::List(one)) => one.into_iter().next().ok_or(INVALID),
        _ => Err(INVALID),
    }
}

/// The scalar that is all that is `found`, as a `target`.
fn scalar(found: Option<Vec<Json>>, target: &ValueType, cast: Cast<'_>) -> Result<Value, Lack> {
    let found = found.ok_or(Lack::Fault)?;
    let part = match found.as_slice() {
        [] => return Err(Lack::Empty),
        [one] => one,
        _ => return Err(Lack::Fault),
    };
    let spelt = match part.root().node() {
        Node::Null => return Ok(Value::Null),
        Node::Array(_) | Node::Object(_) => return Err(Lack::Fault),
        _ if *target == ValueType::Json => return Ok(Value::Json(part.clone())),
        Node::Text(text) => text.to_owned(),
        // So PostgreSQL writes a truth value.
        Node::Bool(true) => String::from("t"),
        Node::Bool(false) => String::from("f"),
        Node::Number(_) => part.to_string(),
    };
    said(spelt, target, cast)
}

/// What is `found`, in an array where it is to be `wrapped`.
fn alone(found: Option<Vec<Json>>, wrapped: Wrapped) -> Result<Json, Lack> {
    let found = found.ok_or(Lack::Fault)?;
    match found.as_slice() {
        [] => Err(Lack::Empty),
        [one] if wrapped != Wrapped::Always => Ok(one.clone()),
        [_, _, ..] if wrapped == Wrapped::Never => Err(Lack::Fault),
        all => Json::array(all.iter().map(Json::root)).map_err(|_| Lack::Fault),
    }
}

/// The document `part` as a `target`.
fn part_as(part: &Json, quotes: Quotes, target: &ValueType, cast: Cast<'_>) -> Result<Value, Lack> {
    let bare = match part.root().node() {
        Node::Text(text) if quotes == Quotes::Omitted => Some(text.to_owned()),
        _ => None,
    };
    match (bare, target) {
        (Some(bare), ValueType::Json) => bare.parse().map(Value::Json).map_err(|_| Lack::Fault),
        (None, ValueType::Json) => Ok(Value::Json(part.clone())),
        (None, ValueType::List { element_type, .. }) => list(part.root(), element_type, cast),
        (Some(bare), _) => said(bare, target, cast),
        (None, _) if is_null(part.root()) && !is_text(target) => Ok(Value::Null),
        (None, _) => said(part.to_string(), target, cast),
    }
}

/// The array `part` as a list of what is each an `element`, or of such lists where the first of
/// it is an array: then all are, and of one length.
fn list(part: JsonRef<'_>, element: &ValueType, cast: Cast<'_>) -> Result<Value, Lack> {
    let Node::Array(items) = part.node() else {
        return if is_null(part) {
            Ok(Value::Null)
        } else {
            Err(Lack::Fault)
        };
    };
    let length = |item: JsonRef<'_>| match item.node() {
        Node::Array(items) => Some(items.count()),
        _ => None,
    };
    let mut items = items.peekable();
    let first = items.peek().copied().and_then(length);
    let is_document = *element == ValueType::Json;
    let entries = items.map(|item| match item.node() {
        _ if is_document => Ok(Value::Json(item.to_json())),
        _ if first.is_some() && length(item) != first => Err(Lack::Fault),
        _ if first.is_some() => list(item, element, cast),
        Node::Null => Ok(Value::Null),
        Node::Text(text) => said(text.to_owned(), element, cast),
        _ => said(item.to_json().to_string(), element, cast),
    });
    entries.collect::<Result<_, _>>().map(Value::List)
}

/// What the text `spelt` says as a `target`. It is no such value where it is too long for one.
fn said(spelt: String, target: &ValueType, cast: Cast<'_>) -> Result<Value, Lack> {
    let most = match target {
        ValueType::String { max_length, .. } | ValueType::Varchar { max_length, .. } => *max_length,
        ValueType::Char { length, .. } => Some(length.unwrap_or(1)),
        _ => None,
    };
    let is_too_long = most.is_some_and(|most| {
        let length = u64::try_from(spelt.chars().count());
        length.is_ok_and(|length| length > most)
    });
    if is_too_long {
        return Err(Lack::Fault);
    }
    cast(Value::Text(spelt), target).map_err(|_| Lack::Fault)
}

fn is_null(part: JsonRef<'_>) -> bool {
    matches!(part.node(), Node::Null)
}

const fn is_text(target: &ValueType) -> bool {
    matches!(
        target,
        ValueType::String { .. } | ValueType::Varchar { .. } | ValueType::Char { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::eval_json_function;

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    /// What there is instead of a value: nothing where it is an error.
    fn or(value: &str) -> Value {
        Value::List(match value {
            "ERROR" => Vec::new(),
            "NULL" => vec![Value::Null],
            value => vec![text(value)],
        })
    }

    fn told(found: Result<Value, ExprEvaluationError>) -> String {
        match found {
            Ok(Value::Null) => "NULL".to_owned(),
            Ok(Value::Text(text)) => text,
            Ok(value) => value.to_string(),
            Err(_) => "ERROR".to_owned(),
        }
    }

    /// `JSON_VALUE` as a `target`, or `empty` and `fault` for want of one.
    fn value(whole: &str, path: &str, target: &str) -> String {
        let arguments = vec![
            text(whole),
            text(path),
            text(r#"{"x": 2}"#),
            text(target),
            or("empty"),
            or("fault"),
        ];
        told(eval_json_function(JsonFunction::Value, arguments))
    }

    /// `JSON_QUERY` in the same way.
    fn query(whole: &str, path: &str, target: &str, shape: [&str; 2]) -> String {
        let [wrapped, quotes] = shape;
        let arguments = vec![
            text(whole),
            text(path),
            text("{}"),
            text(target),
            or("empty"),
            or("fault"),
            text(wrapped),
            text(quotes),
        ];
        told(eval_json_function(JsonFunction::Query, arguments))
    }

    #[test]
    fn a_value_is_the_only_scalar() {
        for (whole, path, target, wanted) in [
            (r#"{"a": "x"}"#, "$.a", "STRING", "x"),
            (r#"{"a": 1}"#, "$.a", "STRING", "1"),
            ("[true, false]", "$[0]", "STRING", "t"),
            ("[true, false]", "$[1]", "STRING", "f"),
            ("[1, 2, 3]", "$[$x]", "INT32", "3"),
            ("[null]", "$[0]", "INT32", "NULL"),
            ("[1, 2]", "$[*]", "INT32", "fault"),
            ("[[1]]", "$[0]", "STRING", "fault"),
            ("[{}]", "$[0]", "JSON", "fault"),
            ("{}", "$.a", "STRING", "empty"),
            ("{}", "strict $.a", "STRING", "fault"),
            (r#""x""#, "$", "INT32", "fault"),
            (r#""x""#, "$", "JSON", r#""x""#),
            (r#""1 day""#, "$", "interval", "P1D"),
            (r#""abc""#, "$", "VARCHAR(3)", "abc"),
            (r#""abc""#, "$", "VARCHAR(2)", "fault"),
            (r#""abc""#, "$", "CHAR(2)", "fault"),
            (r#""abc""#, "$", "CHAR(3)", "abc"),
            ("{}", "$y", "STRING", "ERROR"),
            ("{", "$", "STRING", "ERROR"),
            ("{}", "$.", "STRING", "ERROR"),
            ("{}", "$", "NONE", "ERROR"),
        ] {
            assert_eq!(
                value(whole, path, target),
                wanted,
                "{whole} {path} {target}"
            );
        }
    }

    #[test]
    fn a_document_is_wrapped_or_bare() {
        const PLAIN: [&str; 2] = ["never", "keep"];
        const ALWAYS: [&str; 2] = ["always", "keep"];
        const SEVERAL: [&str; 2] = ["several", "keep"];
        const BARE: [&str; 2] = ["never", "omit"];
        for (whole, path, target, shape, wanted) in [
            ("[1, [2]]", "$[1]", "JSON", PLAIN, "[2]"),
            ("[1, [2]]", "$[*]", "JSON", PLAIN, "fault"),
            ("[1, [2]]", "$[*]", "JSON", ALWAYS, "[1, [2]]"),
            ("[1, [2]]", "$[*]", "JSON", SEVERAL, "[1, [2]]"),
            ("[1, [2]]", "$[1]", "JSON", ALWAYS, "[[2]]"),
            ("[1, [2]]", "$[1]", "JSON", SEVERAL, "[2]"),
            ("[]", "$[*]", "JSON", ALWAYS, "empty"),
            ("[]", "strict $.a", "JSON", ALWAYS, "fault"),
            (r#""x""#, "$", "STRING", PLAIN, r#""x""#),
            (r#""x""#, "$", "STRING", BARE, "x"),
            (r#""x""#, "$", "JSON", BARE, "fault"),
            (r#""[1]""#, "$", "JSON", BARE, "[1]"),
            ("null", "$", "STRING", PLAIN, "null"),
            ("null", "$", "INT32", PLAIN, "NULL"),
            ("5", "$", "INT32", PLAIN, "5"),
            (r#""5""#, "$", "INT32", PLAIN, "fault"),
            ("1", "$", "STRING", ["never", "lose"], "ERROR"),
            ("1", "$", "STRING", ["maybe", "keep"], "ERROR"),
        ] {
            let found = query(whole, path, target, shape);
            assert_eq!(found, wanted, "{whole} {path} {target} {shape:?}");
        }
    }

    #[test]
    fn an_array_is_a_list_of_its_type() {
        for (whole, target, wanted) in [
            (r#"[1, "2", null]"#, "LIST<INT32>", "[1, 2, NULL]"),
            (r#"["a", [1]]"#, "LIST<STRING>", "[a, [1]]"),
            ("[[1, 2], [3, 4]]", "LIST<INT32>", "[[1, 2], [3, 4]]"),
            ("[[1, 2], [3]]", "LIST<INT32>", "fault"),
            ("[[1], 2]", "LIST<INT32>", "fault"),
            ("[1, [2]]", "LIST<INT32>", "fault"),
            (r#"["a", [1]]"#, "LIST<JSON>", r#"["a", [1]]"#),
            ("[]", "LIST<INT32>", "[]"),
            ("null", "LIST<INT32>", "NULL"),
            ("1", "LIST<INT32>", "fault"),
        ] {
            let found = query(whole, "$", target, ["never", "keep"]);
            assert_eq!(found, wanted, "{whole} {target}");
        }
    }

    #[test]
    fn what_is_found_is_told_unless_the_path_does_not_fit() {
        let found = |path: &str, instead: &str| {
            let arguments = ["[1]", path, "{}"]
                .map(text)
                .into_iter()
                .chain([or(instead)]);
            told(eval_json_function(JsonFunction::Found, arguments.collect()))
        };
        assert_eq!(found("$[0]", "fault"), "true");
        assert_eq!(found("$[1]", "fault"), "false");
        assert_eq!(found("strict $[1]", "fault"), "fault");
        assert_eq!(found("strict $[1]", "ERROR"), "ERROR");
        assert_eq!(found("strict $[1]", "NULL"), "NULL");
        let few = ["[1]", "$", "{}"].map(text).to_vec();
        assert_eq!(told(eval_json_function(JsonFunction::Value, few)), "ERROR");
        let null = vec![text("[1]"), Value::Null, text("{}"), or("ERROR")];
        assert_eq!(told(eval_json_function(JsonFunction::Found, null)), "NULL");
        let listed = vec![text("[1]"), text("$"), text("[]"), or("ERROR")];
        assert_eq!(
            told(eval_json_function(JsonFunction::Found, listed)),
            "ERROR"
        );
    }
}
