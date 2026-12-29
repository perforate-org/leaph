//! Values as what rows are told apart by.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use crate::Value;
use crate::join_hash::hash_value_for_join;
use crate::numeric_order::{
    NormalizedNumeric, compare_normalized_numeric, normalized_numeric_parts, small_integer,
};

/// A value that `DISTINCT`, `GROUP BY` and the set operations tell rows apart by, for a
/// `HashMap` or a `HashSet`.
///
/// Numbers are alike when `=` says that they are equal, whatever their types, as are lists and
/// records of such. Unlike under `=`, NULL is like NULL and NaN like NaN.
#[derive(Clone, Debug)]
pub struct GroupKey(Value);

impl GroupKey {
    /// `value` as a key.
    #[must_use]
    pub const fn new(value: Value) -> Self {
        Self(value)
    }

    /// The value.
    #[must_use]
    pub const fn value(&self) -> &Value {
        &self.0
    }

    /// The value.
    #[must_use]
    pub fn into_value(self) -> Value {
        self.0
    }
}

impl From<Value> for GroupKey {
    fn from(value: Value) -> Self {
        Self::new(value)
    }
}

impl PartialEq for GroupKey {
    fn eq(&self, other: &Self) -> bool {
        is_alike(&self.0, &other.0)
    }
}

impl Eq for GroupKey {}

impl Hash for GroupKey {
    fn hash<H: Hasher>(&self, hasher: &mut H) {
        hash_alike(&self.0, hasher);
    }
}

fn is_alike(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (left, right) if left.is_numeric() && right.is_numeric() => {
            compare_normalized_numeric(left, right).map_or_else(
                || Endless::of(left).is_some_and(|left| Endless::of(right) == Some(left)),
                Ordering::is_eq,
            )
        }
        (Value::List(left), Value::List(right)) => {
            left.len() == right.len() && left.iter().zip(right).all(|(l, r)| is_alike(l, r))
        }
        (Value::Record(left), Value::Record(right)) => {
            left.len() == right.len()
                && by_name(left).iter().zip(by_name(right)).all(
                    |((name, value), (other, against))| name == other && is_alike(value, against),
                )
        }
        (Value::Inet(left) | Value::Cidr(left), Value::Inet(right) | Value::Cidr(right)) => {
            left == right
        }
        (left, right) => left == right,
    }
}

/// The fields of a record, which are no others for being in another order.
fn by_name(fields: &[(String, Value)]) -> Vec<&(String, Value)> {
    let mut fields: Vec<_> = fields.iter().collect();
    fields.sort_by(|left, right| left.0.cmp(&right.0));
    fields
}

/// A float that stands for no number.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Endless {
    Nan,
    Above,
    Below,
}

impl Endless {
    fn of(value: &Value) -> Option<Self> {
        let of = |is_nan: bool, is_infinite: bool, is_below: bool| match (is_nan, is_infinite) {
            (true, _) => Some(Self::Nan),
            (false, true) if is_below => Some(Self::Below),
            (false, true) => Some(Self::Above),
            (false, false) => None,
        };
        match value {
            #[cfg(feature = "f16")]
            Value::Float16(v) => of(v.is_nan(), v.is_infinite(), v.is_sign_negative()),
            Value::Float32(v) => of(v.is_nan(), v.is_infinite(), v.is_sign_negative()),
            Value::Float64(v) => of(v.is_nan(), v.is_infinite(), v.is_sign_negative()),
            #[cfg(feature = "f128")]
            Value::Float128(v) => of(v.is_nan(), v.is_infinite(), v.is_sign_negative()),
            #[cfg(feature = "f256")]
            Value::Float256(v) => of(v.is_nan(), v.is_infinite(), v.is_sign_negative()),
            _ => None,
        }
    }
}

/// What a kind of values begins its hash with, past the tags of [`hash_value_for_join`].
#[derive(Hash)]
enum Kind {
    Small,
    Number,
    Endless,
    List,
    Record,
}

fn hash_alike<H: Hasher>(value: &Value, hasher: &mut H) {
    match value {
        value if value.is_numeric() => hash_number(value, hasher),
        Value::List(items) => {
            Kind::List.hash(hasher);
            items.len().hash(hasher);
            for item in items {
                hash_alike(item, hasher);
            }
        }
        Value::Record(fields) => {
            Kind::Record.hash(hasher);
            fields.len().hash(hasher);
            for (name, value) in by_name(fields) {
                name.hash(hasher);
                hash_alike(value, hasher);
            }
        }
        value => hash_value_for_join(value, hasher),
    }
}

/// Hashes the number that `value` stands for: as 64 bits if it is whole and has no more.
fn hash_number<H: Hasher>(value: &Value, hasher: &mut H) {
    let small = |(is_negative, magnitude): (bool, u64), hasher: &mut H| {
        (Kind::Small, is_negative, magnitude).hash(hasher);
    };
    if let Some(integer) = small_integer(value) {
        return small(integer, hasher);
    }
    match normalized_numeric_parts(value) {
        Ok(None) => small((false, 0), hasher),
        Ok(Some(parts)) => match small_whole(&parts) {
            Some(magnitude) => small((parts.negative, magnitude), hasher),
            None => (Kind::Number, parts.negative, parts.point_pos, parts.digits).hash(hasher),
        },
        Err(_) => (Kind::Endless, Endless::of(value)).hash(hasher),
    }
}

/// The magnitude of a whole number, if it has 64 bits at most.
fn small_whole(parts: &NormalizedNumeric) -> Option<u64> {
    let is_whole = usize::try_from(parts.point_pos) == Ok(parts.digits.len());
    is_whole.then(|| parts.digits.parse().ok()).flatten()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::GroupKey;
    use crate::Value;
    use crate::network::Network;

    fn distinct(values: &[Value]) -> usize {
        let keys = values.iter().cloned().map(GroupKey::new);
        keys.collect::<HashSet<_>>().len()
    }

    #[test]
    fn what_is_equal_is_alike_whatever_its_type() {
        let zeros = [
            Value::Int64(0),
            Value::Float64(-0.0),
            Value::Float32(0.0),
            Value::Uint8(0),
        ];
        assert_eq!(distinct(&zeros), 1);
        let fives = [Value::Int8(5), Value::Float64(5.0), Value::Uint128(5)];
        let lists = fives.clone().map(|five| Value::List(vec![five]));
        assert_eq!((distinct(&fives), distinct(&lists)), (1, 1));
        let network = Network::read_block("10.1").unwrap();
        let networks = [Value::Inet(network), Value::Cidr(network)];
        assert_eq!(distinct(&networks), 1);
        let field = |name: &str, value| (name.to_owned(), value);
        let records = [
            Value::Record(vec![
                field("a", Value::Int64(1)),
                field("b", Value::Bool(true)),
            ]),
            Value::Record(vec![
                field("b", Value::Bool(true)),
                field("a", Value::Float32(1.0)),
            ]),
        ];
        assert_eq!(distinct(&records), 1);
        let others = [
            Value::List(vec![Value::Int64(1)]),
            Value::List(vec![Value::Int64(1), Value::Int64(1)]),
            Value::Record(vec![field("a", Value::Int64(1))]),
            Value::Record(vec![field("b", Value::Int64(1))]),
            Value::Int64(1),
            Value::Int64(-1),
            Value::Text("1".to_owned()),
            Value::Bool(true),
        ];
        assert_eq!(distinct(&others), others.len());
    }

    #[test]
    fn null_is_like_null_and_nan_like_nan() {
        assert_eq!(distinct(&[Value::Null, Value::Null]), 1);
        let endless = [
            Value::Float64(f64::NAN),
            Value::Float32(-f32::NAN),
            Value::Float64(f64::INFINITY),
            Value::Float32(f32::INFINITY),
            Value::Float64(f64::NEG_INFINITY),
            Value::Float64(f64::MAX),
        ];
        assert_eq!(distinct(&endless), 4);
    }
}
