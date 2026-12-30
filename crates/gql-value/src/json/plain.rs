//! Documents of other values, and other values of documents.

use super::{Json, JsonRef, Node};
use crate::Value;

impl Json {
    /// `value` as a document: a list is an array, a record an object, a number the same number,
    /// and a date, a time, a duration, a UUID, an address, or what a search is of the string that shows it.
    ///
    /// `None` for what JSON has no words for: a number that is not finite, bytes, a path, or
    /// lists too deep in each other.
    #[must_use]
    pub fn of(value: &Value) -> Option<Self> {
        match value {
            Value::Null => Some(Self::null()),
            Value::Bool(value) => Some(Self::bool(*value)),
            Value::Text(text) => Some(Self::text(text)),
            Value::Json(whole) => Some(whole.clone()),
            Value::Float32(value) => Self::number(&value.to_string()),
            Value::Float64(value) => Self::number(&value.to_string()),
            Value::List(all) => {
                let all = all.iter().map(Self::of).collect::<Option<Vec<_>>>()?;
                Self::array(all.iter().map(Self::root)).ok()
            }
            Value::Record(fields) => {
                let fields = fields
                    .iter()
                    .map(|(key, value)| Some((key.as_str(), Self::of(value)?)));
                let fields = fields.collect::<Option<Vec<_>>>()?;
                Self::object(fields.iter().map(|(key, value)| (*key, value.root()))).ok()
            }
            Value::Bytes(_) | Value::Path(_) | Value::Extension(_) => None,
            number if number.is_numeric() => Self::number(&number.to_string()),
            shown => Some(Self::text(&shown.to_string())),
        }
    }
}

impl JsonRef<'_> {
    /// The value of another kind that says the same: of a string, a truth value, or a number,
    /// which is an integer or, as most readers of JSON have it, the nearest `Float64`.
    #[must_use]
    pub fn plain(self) -> Option<Value> {
        match self.node() {
            Node::Text(text) => Some(Value::Text(text.to_owned())),
            Node::Bool(value) => Some(Value::Bool(value)),
            Node::Number(number) => {
                if let Some(whole) = number.to_i64() {
                    return Some(Value::Int64(whole));
                }
                let digits = number.to_string();
                let whole = digits.parse().ok().map(Value::Int128);
                whole.or_else(|| {
                    let near: f64 = digits.parse().ok()?;
                    near.is_finite().then_some(Value::Float64(near))
                })
            }
            Node::Null | Node::Array(_) | Node::Object(_) => None,
        }
    }
}
