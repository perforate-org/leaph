//! Every operation against its definition on integers of any size.

#![expect(
    clippy::unwrap_used,
    clippy::float_cmp,
    reason = "a test panics where it fails, and floats here are the same or not"
)]

use std::cmp::Ordering;
use std::str::FromStr;

use leaph_decimal::{
    ArithmeticError, Decimal, ParseError, Sign, Sum, read_number_key, write_number_key,
};
use num_bigint::Sign as BigSign;
use num_bigint::{BigInt, BigUint};
use proptest::prelude::*;

fn power(k: u32) -> BigInt {
    BigInt::from(10).pow(k)
}

/// The numerator over `10^38`.
fn at_finest(number: Decimal) -> BigInt {
    BigInt::from(number.mantissa()) * power(38 - number.scale())
}

/// The decimal nearest to `n / d`, by the definition: the finest scale at which 38 digits hold it.
fn nearest(n: &BigInt, d: &BigInt) -> Result<Decimal, ArithmeticError> {
    let negative = (n.sign() == BigSign::Minus) != (d.sign() == BigSign::Minus);
    let (n, d) = (
        BigInt::from(n.magnitude().clone()),
        BigInt::from(d.magnitude().clone()),
    );
    (0..=38)
        .rev()
        .find_map(|scale| {
            let mantissa = i128::try_from((&n * power(scale) * 2 + &d) / (&d * 2)).ok()?;
            Decimal::new(if negative { -mantissa } else { mantissa }, scale)
        })
        .ok_or(ArithmeticError::Overflow)
}

/// Digits of any length, with runs of zeros and nines.
fn digits(most: usize) -> impl Strategy<Value = String> {
    let digit = prop_oneof![3 => Just('0'), 2 => Just('9'), 1 => Just('5'), 4 => proptest::char::range('0', '9')];
    proptest::collection::vec(digit, 1..=most).prop_map(String::from_iter)
}

fn decimal() -> impl Strategy<Value = Decimal> {
    let scale = prop_oneof![Just(0), Just(2), 0..10u32, 0..=38u32];
    (digits(38), scale, any::<bool>()).prop_map(|(digits, scale, negative)| {
        let mantissa: i128 = digits.parse().unwrap();
        Decimal::new(if negative { -mantissa } else { mantissa }, scale).unwrap()
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4_000))]

    #[test]
    fn arithmetic_rounds_the_exact_result(a in decimal(), b in decimal()) {
        let (x, y, one) = (at_finest(a), at_finest(b), power(38));
        prop_assert_eq!(a.checked_add(b), nearest(&(&x + &y), &one));
        prop_assert_eq!(a.checked_sub(b), nearest(&(&x - &y), &one));
        prop_assert_eq!(a.checked_mul(b), nearest(&(&x * &y), &(&one * &one)));
        if b.is_zero() {
            prop_assert_eq!(a.checked_div(b), Err(ArithmeticError::DivisionByZero));
            prop_assert_eq!(a.checked_rem(b), Err(ArithmeticError::DivisionByZero));
        } else {
            prop_assert_eq!(a.checked_div(b), nearest(&x, &y));
            prop_assert_eq!(at_finest(a.checked_rem(b).unwrap()), &x % &y);
        }
        prop_assert_eq!(a.cmp(&b), x.cmp(&y));
        prop_assert_eq!(a == b, x == y);
    }

    #[test]
    fn rounding_to_a_scale(a in decimal(), scale in 0..=40u32) {
        let x = at_finest(a);
        let cut = power(38u32.saturating_sub(scale));
        let half = if a.is_negative() { -&cut / 2 } else { &cut / 2 };
        prop_assert_eq!(at_finest(a.round(scale)), (&x + half) / &cut * &cut);
        let one = power(38);
        let whole = &x / &one * &one;
        prop_assert_eq!(at_finest(a.trunc()), whole.clone());
        let below = if whole > x { &whole - &one } else { whole.clone() };
        prop_assert_eq!(at_finest(a.floor()), below);
        let above = if whole < x { &whole + &one } else { whole };
        prop_assert_eq!(at_finest(a.ceil()), above);
        prop_assert_eq!(at_finest(a.abs()), BigInt::from(x.magnitude().clone()));
    }

    #[test]
    fn sums_need_no_order(parts in proptest::collection::vec(decimal(), 1..12), at in any::<prop::sample::Index>()) {
        let exact: BigInt = parts.iter().copied().map(at_finest).sum();
        let sum: Sum = parts.iter().copied().collect();
        prop_assert_eq!(sum.total(), nearest(&exact, &power(38)));
        let count = parts.len();
        prop_assert_eq!(sum.mean(u64::try_from(count).unwrap()), nearest(&exact, &(power(38) * count)));

        let (front, back) = parts.split_at(at.index(count));
        let mut other: Sum = back.iter().rev().copied().collect();
        other.merge(front.iter().copied().collect());
        prop_assert_eq!(other, sum);
    }

    #[test]
    fn a_part_many_times(first in decimal(), part in decimal(), times in prop_oneof![0..5u64, any::<u64>()]) {
        let exact = at_finest(first) + at_finest(part) * times;
        let mut sum: Sum = [first].into_iter().collect();
        sum.add_times(part, times);
        prop_assert_eq!(sum.total(), nearest(&exact, &power(38)));
        let count = u64::MAX;
        prop_assert_eq!(sum.mean(count), nearest(&exact, &(power(38) * count)));
    }

    #[test]
    fn text_reads_back(a in decimal(), pad in 0..45u32) {
        let text = a.to_string();
        prop_assert_eq!(Decimal::from_str(&text), Ok(a));
        prop_assert!(a.scale() == 0 || !text.ends_with('0'));
        let shown = a.shown(pad).to_string();
        prop_assert_eq!(Decimal::from_str(&shown), Ok(a));
        let fraction = shown.split_once('.').map_or(0, |(_, fraction)| fraction.len());
        prop_assert_eq!(u32::try_from(fraction).unwrap(), a.scale().max(pad));
    }

    /// Text of any length rounds once, from all of its digits.
    #[test]
    fn long_text_rounds_once(
        whole in digits(45), fraction in digits(60), exponent in -50..50i32, scale in 0..=38u32, negative in any::<bool>(),
    ) {
        let sign = if negative { "-" } else { "" };
        let text = format!("{sign}{whole}.{fraction}e{exponent}");
        let n = BigInt::from_str(&format!("{sign}{whole}{fraction}")).unwrap();
        let point = exponent - i32::try_from(fraction.len()).unwrap();
        let (n, d) = if point >= 0 { (n * power(point.unsigned_abs()), power(0)) } else { (n, power(point.unsigned_abs())) };

        let twice = &n * power(scale) * 2;
        let mantissa = (&twice + if negative { -&d } else { d.clone() }) / (&d * 2);
        // Trailing zeros may bring the mantissa back within range.
        let expected = (0..=scale).rev().find_map(|coarser| {
            let drop = power(scale - coarser);
            ((&mantissa % &drop) == BigInt::ZERO).then(|| Decimal::new(i128::try_from(&mantissa / drop).ok()?, coarser))?
        });
        prop_assert_eq!(Decimal::parse_rounded(&text, scale), expected.ok_or(ParseError::TooManyDigits), "{}", text);

        let exact = nearest(&n, &d).ok().filter(|near| at_finest(*near) * &d == n * power(38));
        prop_assert_eq!(Decimal::from_str(&text), exact.ok_or(ParseError::TooManyDigits), "{}", text);
    }

    #[test]
    fn bytes_read_back(a in decimal(), after in proptest::collection::vec(any::<u8>(), 0..20)) {
        let mut bytes = a.to_bytes().as_slice().to_vec();
        bytes.extend(&after);
        prop_assert_eq!(Decimal::from_bytes(&bytes), Some((a, &after[..])));
        let mut key = a.to_key().as_slice().to_vec();
        key.extend(&after);
        prop_assert_eq!(Decimal::from_key(&key), Some((a, &after[..])));
    }

    #[test]
    fn floats_go_there_and_back(value in any::<f64>(), a in decimal()) {
        prop_assert_eq!(a.to_f64(), a.to_string().parse::<f64>().unwrap());
        let near = Decimal::from_f64(value);
        prop_assert_eq!(near.is_some(), value.abs() < 1e38);
        // The shortest text of a float within range has at most 17 digits.
        if (1e-20..1e38).contains(&value.abs()) {
            prop_assert_eq!(near.unwrap().to_f64(), value);
        }
    }

    #[test]
    fn like_rust_decimal(x in -1_000_000_000_000..1_000_000_000_000i64, y in -1_000_000_000..1_000_000_000i64, p in 0..7u32, q in 0..7u32) {
        let (a, b) = (Decimal::new(x.into(), p).unwrap(), Decimal::new(y.into(), q).unwrap());
        let (c, d) = (rust_decimal::Decimal::new(x, p), rust_decimal::Decimal::new(y, q));
        prop_assert_eq!(a.checked_add(b).unwrap().to_string(), (c + d).normalize().to_string());
        prop_assert_eq!(a.checked_mul(b).unwrap().to_string(), (c * d).normalize().to_string());
        prop_assert_eq!(a.cmp(&b), c.cmp(&d));
    }
}

/// Any number a key is written for, exactly: `mantissa / 10^scale`.
#[derive(Clone, Debug)]
struct Number {
    mantissa: BigInt,
    scale: u32,
}

impl Number {
    fn of_float(value: f64) -> Self {
        let bits = value.to_bits();
        let exponent = i32::try_from(bits >> 52 & 0x7FF).unwrap();
        let fraction = bits & ((1 << 52) - 1);
        let mantissa = fraction | u64::from(exponent > 0) << 52;
        let exponent = exponent.max(1) - 1075;
        let mantissa = BigInt::from(mantissa) * if value.is_sign_negative() { -1 } else { 1 };
        // m / 2^e = m * 5^e / 10^e
        let size = exponent.unsigned_abs();
        if exponent >= 0 {
            Self {
                mantissa: mantissa << size,
                scale: 0,
            }
        } else {
            Self {
                mantissa: mantissa * BigInt::from(5).pow(size),
                scale: size,
            }
        }
    }

    fn key(&self) -> Vec<u8> {
        let (sign, magnitude) = match self.mantissa.sign() {
            BigSign::Minus => (Sign::Minus, self.mantissa.magnitude()),
            BigSign::NoSign | BigSign::Plus => (Sign::Plus, self.mantissa.magnitude()),
        };
        let text = if *magnitude == BigUint::ZERO {
            String::new()
        } else {
            magnitude.to_string()
        };
        let point = i32::try_from(text.len()).unwrap() - i32::try_from(self.scale).unwrap();
        let mut key = Vec::new();
        write_number_key(sign, text.trim_end_matches('0').as_bytes(), point, &mut key);
        key
    }

    fn cmp(&self, other: &Self) -> Ordering {
        let scale = self.scale.max(other.scale);
        (&self.mantissa * power(scale - self.scale))
            .cmp(&(&other.mantissa * power(scale - other.scale)))
    }
}

fn number() -> impl Strategy<Value = Number> {
    let of = |number: Decimal| Number {
        mantissa: number.mantissa().into(),
        scale: number.scale(),
    };
    prop_oneof![
        decimal().prop_map(of),
        // Close together, so that many are equal or almost so.
        (-300..300i128, 0..4u32)
            .prop_map(move |(mantissa, scale)| of(Decimal::new(mantissa, scale).unwrap())),
        (-300..300i32).prop_map(|n| Number::of_float(f64::from(n) / 100.0)),
        any::<f64>()
            .prop_filter("finite", |value| value.is_finite())
            .prop_map(Number::of_float),
        any::<[u8; 32]>().prop_map(|bytes| Number {
            mantissa: BigInt::from_signed_bytes_le(&bytes),
            scale: 0
        }),
        prop::sample::select(vec![
            1e123,
            1e124,
            1e125,
            1e-124,
            1e-125,
            1e-126,
            f64::MAX,
            f64::MIN,
            5e-324,
            -5e-324,
            0.0,
            -0.0
        ])
        .prop_map(Number::of_float),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(10_000))]

    #[test]
    fn keys_sort_as_numbers_do(a in number(), b in number()) {
        let (x, y) = (a.key(), b.key());
        prop_assert_eq!(x.cmp(&y), a.cmp(&b));
        prop_assert!(x == y || !y.starts_with(&x));
    }

    #[test]
    fn a_decimal_has_the_key_of_its_number(a in decimal()) {
        let number = Number { mantissa: a.mantissa().into(), scale: a.scale() };
        let key = a.to_key();
        prop_assert_eq!(key.as_slice(), number.key());
    }

    #[test]
    fn a_key_reads_back_as_its_number(a in number(), after in proptest::collection::vec(any::<u8>(), 0..3)) {
        let key = a.key();
        let bytes = [&key[..], &after].concat();
        let mut digits = Vec::new();
        let (sign, point, rest) = read_number_key(&bytes, &mut digits).unwrap();
        prop_assert_eq!(rest, &after[..]);
        prop_assert!(digits.first() != Some(&b'0') && digits.last() != Some(&b'0'));
        let mut again = Vec::new();
        write_number_key(sign, &digits, point, &mut again);
        prop_assert_eq!(&again, &key);
        for cut in 0..key.len() {
            prop_assert_eq!(read_number_key(&key[..cut], &mut Vec::new()), None);
        }
    }

    /// What reads as a key is what its number writes.
    #[test]
    fn each_number_has_one_key(
        first in prop_oneof![any::<u8>(), Just(0xFFu8), Just(0x81u8), Just(0x7Eu8), Just(0u8)],
        rest in proptest::collection::vec(prop_oneof![0..3u8, 125..131u8, 250..=255u8, any::<u8>()], 0..12),
    ) {
        let bytes: Vec<u8> = std::iter::once(first).chain(rest).collect();
        let mut digits = Vec::new();
        if let Some((sign, point, after)) = read_number_key(&bytes, &mut digits) {
            let mut key = Vec::new();
            write_number_key(sign, &digits, point, &mut key);
            prop_assert_eq!([&key[..], after].concat(), bytes);
        }
    }

    /// What reads as a number is what that number writes, so equal bytes and equal numbers are one.
    #[test]
    fn each_number_has_one_form(
        first in prop_oneof![any::<u8>(), 0xA0..0xE0u8, 0x20..0x60u8],
        rest in proptest::collection::vec(prop_oneof![0..3u8, 250..=255u8, any::<u8>()], 0..22),
    ) {
        let bytes: Vec<u8> = std::iter::once(first).chain(rest).collect();
        if let Some((number, after)) = Decimal::from_bytes(&bytes) {
            prop_assert_eq!([number.to_bytes().as_slice(), after].concat(), bytes.clone());
        }
        if let Some((number, after)) = Decimal::from_key(&bytes) {
            prop_assert_eq!([number.to_key().as_slice(), after].concat(), bytes);
        }
    }
}

fn d(text: &str) -> Decimal {
    text.parse().unwrap()
}

#[test]
fn a_tie_goes_away_from_zero() {
    for (text, scale, rounded) in [
        ("2.5", 0, "3"),
        ("-2.5", 0, "-3"),
        ("0.125", 2, "0.13"),
        ("9.995", 2, "10"),
    ] {
        assert_eq!(d(text).round(scale), d(rounded));
        assert_eq!(Decimal::parse_rounded(text, scale), Ok(d(rounded)));
    }
}

#[test]
fn the_ends_of_the_range() {
    let nines = "9".repeat(38);
    let largest = d(&nines);
    let smallest = d("1e-38");
    assert_eq!(largest.checked_add(d("0.4")), Ok(largest));
    assert_eq!(
        largest.checked_add(d("0.5")),
        Err(ArithmeticError::Overflow)
    );
    assert_eq!(largest.checked_mul(largest), Err(ArithmeticError::Overflow));
    assert_eq!(
        largest.checked_div(smallest),
        Err(ArithmeticError::Overflow)
    );
    assert_eq!(smallest.checked_div(d("2")), Ok(smallest));
    assert_eq!(smallest.checked_div(d("3")), Ok(Decimal::ZERO));
    assert_eq!(smallest.checked_div(largest), Ok(Decimal::ZERO));
    // 0.99…95 to one digit less is 1.
    assert_eq!(
        Decimal::parse_rounded(&format!("0.{nines}5"), 38),
        Ok(d("1"))
    );
    assert_eq!(
        Decimal::parse_rounded(&format!("{nines}.5"), 0),
        Err(ParseError::TooManyDigits)
    );
    assert_eq!(Decimal::try_from(i128::MAX).ok(), None);
    assert_eq!(Decimal::try_from(largest.mantissa()), Ok(largest));
}

#[test]
fn the_mean_of_decimals_whose_sum_is_none() {
    let largest = d(&"9".repeat(38));
    let sum: Sum = [largest; 3].into_iter().collect();
    assert_eq!(sum.total(), Err(ArithmeticError::Overflow));
    assert_eq!(sum.mean(3), Ok(largest));
    assert_eq!(sum.mean(0), Err(ArithmeticError::DivisionByZero));
}

#[test]
fn what_is_no_number() {
    for text in [
        "", ".", "-", "+.", "1.2.3", "1_000", " 1", "1 ", "e5", "1e", "1e+", "1e1.5", "0x1", "NaN",
        "Infinity", "--1", "١",
    ] {
        assert_eq!(
            text.parse::<Decimal>(),
            Err(ParseError::Malformed),
            "{text}"
        );
    }
    for (text, number) in [
        ("5.", "5"),
        (".5", "0.5"),
        ("+1", "1"),
        ("-0.00", "0"),
        ("0e99999999999999999999", "0"),
        ("1E2", "100"),
        ("0001.10", "1.1"),
    ] {
        assert_eq!(d(text), d(number), "{text}");
    }
    assert_eq!(
        "1e99999999999999999999".parse::<Decimal>(),
        Err(ParseError::TooManyDigits)
    );
    assert_eq!(
        Decimal::parse_rounded("1e-99999999999999999999", 2),
        Ok(Decimal::ZERO)
    );
}

#[test]
fn floats_are_taken_as_written() {
    assert_eq!(Decimal::from_f64(0.1), Some(d("0.1")));
    assert_eq!(Decimal::from_f32(0.1), Some(d("0.1")));
    assert_eq!(Decimal::from_f64(-1e-300), Some(Decimal::ZERO));
    for none in [f64::NAN, f64::INFINITY, 1e38, -1e300] {
        assert_eq!(Decimal::from_f64(none), None);
    }
}

#[test]
fn what_a_column_holds() {
    for (text, precision, scale, fits) in [
        ("99.99", 4, 2, true),
        ("100", 4, 2, false),
        ("0.999", 4, 2, false),
        ("0", 0, 0, true),
        ("0.01", 2, 2, true),
        ("1", 2, 2, false),
        ("1", 2, 3, false),
        ("1", 1000, 0, true),
    ] {
        assert_eq!(
            d(text).fits(precision, scale),
            fits,
            "{text} DECIMAL({precision}, {scale})"
        );
    }
}

#[test]
fn small_numbers_take_few_bytes() {
    for (text, value, key) in [
        ("0", 2, 1),
        ("12.5", 2, 3),
        ("1234567.89", 5, 6),
        (&"9".repeat(38), 17, 20),
    ] {
        assert_eq!(
            (
                d(text).to_bytes().as_slice().len(),
                d(text).to_key().as_slice().len()
            ),
            (value, key),
            "{text}"
        );
    }
}

/// Every number of three digits at every scale: keys that ascend one by one ascend for any two.
#[test]
fn keys_of_all_short_numbers_sort() {
    let mut numbers: Vec<Decimal> = (0..=38)
        .flat_map(|scale| (-999..=999).filter_map(move |mantissa| Decimal::new(mantissa, scale)))
        .collect();
    numbers.sort();
    numbers.dedup();
    let keys: Vec<Vec<u8>> = numbers
        .iter()
        .map(|n| n.to_key().as_slice().to_vec())
        .collect();
    assert!(keys.is_sorted_by(|a, b| a < b && !b.starts_with(a)));
}

#[test]
fn integers_come_and_go() {
    assert_eq!(Decimal::from(1).to_string(), "1");
    assert_eq!(Decimal::from(u8::MAX), Decimal::from(i64::from(u8::MAX)));
    assert_eq!(u64::try_from(Decimal::from(u64::MAX)), Ok(u64::MAX));
    assert_eq!(i8::try_from(Decimal::from(-128)), Ok(i8::MIN));
    assert!(i8::try_from(Decimal::from(128)).is_err());
    assert!(u8::try_from(Decimal::from(-1)).is_err());
    let half: Decimal = "1.5".parse().unwrap();
    assert!(i64::try_from(half).is_err());
    assert_eq!(i64::try_from(half.trunc()), Ok(1));
}

#[test]
fn debug_text_is_the_number() {
    let number: Decimal = "-1.50".parse().unwrap();
    assert_eq!(format!("{number:?}"), "-1.5");
}
