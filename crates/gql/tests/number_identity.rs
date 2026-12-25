//! One rule says which numbers are equal and in what order all are, whatever their types: in
//! comparisons, in index keys and in what `DISTINCT` and `GROUP BY` tell rows apart by.

#![cfg_attr(feature = "f128", feature(f128))]
#![cfg(all(
    feature = "cmp",
    feature = "join_hash",
    feature = "decimal",
    feature = "f16"
))]
#![expect(clippy::unwrap_used, reason = "tests")]

use std::cmp::Ordering;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};

use leaph_gql::value::cmp::compare_values;
use leaph_gql::value::group_key::GroupKey;
use leaph_gql::{Value, value_to_index_key_bytes};

/// Numbers that are near each other or equal across types, in each type that can hold them.
fn numbers() -> Vec<Value> {
    let mut texts: Vec<String> = [
        "0",
        "0.1",
        "0.2",
        "0.3",
        "0.5",
        "1",
        "1.1",
        "1.5",
        "2.5",
        "3.14",
        "19.99",
        "100",
        "0.007",
        "1e-7",
        "0.333251953125",
        "0.33325",
        "65504",
        "2048",
        "2049",
        "0.10000000149011612",
        "0.100000001490116119384765625",
        "0.1000000000000000055511151231257827",
        "0.30000000000000004",
        "19.989999771118164",
        "99999999999999999999999999999999999999",
        "12345678901234567890.123456789012345678",
        // Past the decimals, and around where the powers of 100 no longer fit a key's first byte.
        "340282366920938463463374607431768211455",
        "1e39",
        "1e-39",
        "1e123",
        "1e124",
        "1.5e124",
        "1e125",
        "1e-124",
        "1e-125",
        "1e-126",
        "1e300",
        "1e-300",
    ]
    .map(str::to_owned)
    .to_vec();
    // Around the powers of two and of ten, where floats begin to skip whole numbers.
    let powers = [23, 24, 31, 32, 53, 54, 60, 63, 64, 100].map(|power| 1_i128 << power);
    let tens = [15, 16, 17, 18, 19, 22, 23].map(|power| 10_i128.pow(power));
    // The shortest text that reads as the `FLOAT64` of 2^60, which is another number.
    for whole in powers
        .into_iter()
        .chain(tens)
        .chain([1_152_921_504_606_847_000])
    {
        texts.extend((-1..=1).map(|past| (whole + past).to_string()));
    }
    let halves = texts
        .iter()
        .filter(|text| text.len() < 20 && !text.contains(['.', 'e']));
    let halves: Vec<_> = halves.map(|text| format!("{text}.5")).collect();
    texts.extend(halves);
    let below: Vec<_> = texts.iter().map(|text| format!("-{text}")).collect();
    texts.extend(below);
    texts.iter().flat_map(|text| in_each_type(text)).collect()
}

/// What `text` reads as in each type that takes it, floats rounding it.
fn in_each_type(text: &str) -> Vec<Value> {
    let mut values = Vec::new();
    let near: f64 = text.parse().unwrap();
    values.push(Value::Float64(near));
    let single: f32 = text.parse().unwrap();
    if single.is_finite() {
        values.push(Value::Float32(single));
    }
    let short = half::f16::from_f64(near);
    if short.is_finite() {
        values.push(Value::Float16(short));
    }
    values.extend(text.parse().ok().map(Value::Decimal));
    values.extend(text.parse().ok().map(Value::Int8));
    values.extend(text.parse().ok().map(Value::Int32));
    values.extend(text.parse().ok().map(Value::Int64));
    values.extend(text.parse().ok().map(Value::Int128));
    values.extend(text.parse().ok().map(Value::Uint64));
    values.extend(text.parse().ok().map(Value::Uint128));
    #[cfg(feature = "f128")]
    values.extend([Value::Float128(near.into())]);
    values
}

#[test]
fn numbers_of_all_types_have_one_order() {
    let mut numbers: Vec<_> = numbers()
        .into_iter()
        .map(|value| (value_to_index_key_bytes(&value).unwrap().unwrap(), value))
        .collect();
    assert!(numbers.len() > 1_000, "{}", numbers.len());
    numbers.sort_by(|left, right| left.0.cmp(&right.0));
    let hasher = BuildHasherDefault::<DefaultHasher>::default();
    let grouped: Vec<_> = (numbers.iter())
        .map(|(_, value)| GroupKey::new(value.clone()))
        .map(|key| (hasher.hash_one(&key), key))
        .collect();
    // The keys are bytes, whose order is total: what agrees with it for every pair is as well,
    // so that no `a = b` and `b = c` leave `a <> c`.
    for (left, left_group) in numbers.iter().zip(&grouped) {
        for (right, right_group) in numbers.iter().zip(&grouped) {
            let order = left.0.cmp(&right.0);
            let pair = (&left.1, &right.1);
            assert_eq!(compare_values(pair.0, pair.1), Some(order), "{pair:?}");
            assert_eq!(left_group.1 == right_group.1, order.is_eq(), "{pair:?}");
            assert_eq!(left_group.0 == right_group.0, order.is_eq(), "{pair:?}");
        }
    }
}

#[test]
fn a_whole_float_is_the_number_that_it_holds() {
    let float = Value::Float64(2f64.powi(60));
    let is = |whole| compare_values(&float, &Value::Int64(whole));
    assert_eq!(is(1_152_921_504_606_846_976), Some(Ordering::Equal));
    // The shortest text that reads as it.
    assert_eq!(is(1_152_921_504_606_847_000), Some(Ordering::Less));
}

#[test]
fn a_wider_float_made_of_a_float_with_a_fraction_is_another_number() {
    let (narrow, wide) = (Value::Float32(0.1), Value::Float64(0.1));
    assert_eq!(compare_values(&narrow, &wide), Some(Ordering::Equal));
    // A cast keeps the bits of the binary value, as PostgreSQL's does, and not the digits.
    let cast = Value::Float64(0.1_f32.into());
    assert_eq!(compare_values(&cast, &wide), Some(Ordering::Greater));
    assert_eq!(compare_values(&cast, &narrow), Some(Ordering::Greater));
}
