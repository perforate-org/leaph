//! Exact numeric normalization for comparisons and sortable index keys.
//!
//! Numbers of all types are ordered by one number that each stands for. That of an integer, a
//! decimal and a whole float is its value. A float of 16, 32 or 64 bits with a fraction stands for
//! the shortest decimal that reads back as it, which is how it is written and shown: `0.1` is the
//! same number as a float of 32 or 64 bits and as a decimal. Each float has an interval of numbers
//! that read as it, and stands for one in its own, so floats of one type are in the order of their
//! values, and the order of all numbers is total. The infinities have no digits, and so no key, but
//! compare: one is more than each number, the other less, and each is equal to itself. NaN compares
//! with nothing.

use crate::Value;
#[cfg(feature = "decimal")]
use crate::types::Decimal;
use num_bigint::BigUint;
use num_traits::{One, Zero};
use std::cmp::Ordering;

/// Why a value has no exact numeric normal form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumericOrderError {
    /// A float is NaN or infinite.
    NonFiniteFloat,
    /// The value is not numeric, or its magnitude does not fit the normal form.
    UnsupportedValue,
}

/// The exact value of a nonzero number in decimal scientific form: `0.digits × 10^point_pos`,
/// negated when `negative` is set.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NormalizedNumeric {
    /// Whether the number is below zero.
    pub negative: bool,
    /// Decimal significand digits, with no leading zeros and no trailing zeros after the point.
    pub digits: String,
    /// Position of the decimal point counted from the start of `digits`; negative when the point
    /// sits before leading zeros that were stripped.
    pub point_pos: i32,
}

impl NormalizedNumeric {
    /// Orders two normalized numbers by their exact numeric value.
    #[must_use]
    pub fn cmp_numeric(&self, other: &Self) -> Ordering {
        match (self.negative, other.negative) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => cmp_magnitude(self, other),
            (true, true) => cmp_magnitude(other, self),
        }
    }
}

/// The normal form of the number that a numeric value stands for, so that values of different
/// numeric types compare by it. Returns `Ok(None)` for zero (of any sign).
///
/// # Errors
///
/// Returns [`NumericOrderError::NonFiniteFloat`] for a NaN or infinite float, and
/// [`NumericOrderError::UnsupportedValue`] for a non-numeric value or one whose digits do not fit
/// the normal form.
pub fn normalized_numeric_parts(
    value: &Value,
) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    match value {
        value if value.is_signed_int() => signed_integer_parts(value),
        value if value.is_unsigned_int() => unsigned_integer_parts(value),
        #[cfg(feature = "decimal")]
        Value::Decimal(value) => {
            if value.is_zero() {
                return Ok(None);
            }
            let magnitude = value.mantissa().unsigned_abs();
            Ok(Some(parts_from_digits_and_scale(
                value.is_negative(),
                u64::try_from(magnitude).map_or_else(|_| magnitude.to_string(), decimal_digits),
                value.scale(),
            )?))
        }
        #[cfg(feature = "f16")]
        Value::Float16(value) => {
            if !value.is_finite() {
                return Err(NumericOrderError::NonFiniteFloat);
            }
            if value.to_f64().fract() != 0.0 {
                return shortest_f16_parts(*value);
            }
            binary_float_parts(
                value.is_sign_negative(),
                u64::from(value.to_bits() & 0x03ff),
                u32::from((value.to_bits() >> 10) & 0x001f),
                10,
                15,
            )
        }
        Value::Float32(value) => {
            if !value.is_finite() {
                return Err(NumericOrderError::NonFiniteFloat);
            }
            if value.fract() != 0.0 {
                return written_parts(&format!("{value:e}"));
            }
            let bits = value.to_bits();
            binary_float_parts(
                value.is_sign_negative(),
                u64::from(bits & 0x007f_ffff),
                (bits >> 23) & 0x00ff,
                23,
                127,
            )
        }
        Value::Float64(value) => {
            if !value.is_finite() {
                return Err(NumericOrderError::NonFiniteFloat);
            }
            if value.fract() != 0.0 {
                return written_parts(&format!("{value:e}"));
            }
            let bits = value.to_bits();
            binary_float_parts(
                value.is_sign_negative(),
                bits & 0x000f_ffff_ffff_ffff,
                ((bits >> 52) & 0x07ff) as u32,
                52,
                1023,
            )
        }
        #[cfg(feature = "f128")]
        Value::Float128(value) => {
            if !value.is_finite() {
                return Err(NumericOrderError::NonFiniteFloat);
            }
            let bits = value.to_bits();
            let fraction = BigUint::from(bits & ((1u128 << 112) - 1));
            binary_float_big_parts(
                value.is_sign_negative(),
                fraction,
                ((bits >> 112) & 0x7fff) as u32,
                112,
                16383,
            )
        }
        #[cfg(feature = "f256")]
        Value::Float256(value) => {
            if !value.is_finite() {
                return Err(NumericOrderError::NonFiniteFloat);
            }
            let (hi, lo) = value.to_bits();
            let hi_fraction_bits = 108usize;
            let fraction_mask = (1u128 << hi_fraction_bits) - 1;
            let fraction = (BigUint::from(hi & fraction_mask) << 128usize) | BigUint::from(lo);
            binary_float_big_parts(
                (hi >> 127) != 0,
                fraction,
                ((hi >> hi_fraction_bits) & 0x7ffff) as u32,
                236,
                262_143,
            )
        }
        _ => Err(NumericOrderError::UnsupportedValue),
    }
}

/// A float that stands for no number.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Endless {
    Nan,
    Above,
    Below,
}

impl Endless {
    pub(crate) fn of(value: &Value) -> Option<Self> {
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

    /// Where it is from all that have an end; `None` for NaN, which is nowhere.
    const fn side(self) -> Option<Ordering> {
        match self {
            Self::Nan => None,
            Self::Above => Some(Ordering::Greater),
            Self::Below => Some(Ordering::Less),
        }
    }
}

/// Compares two numeric values by exact value across numeric types: an infinity is equal to itself,
/// and more, or less, than all else. Returns `None` for NaN, and when either is not numeric or has
/// digits that do not fit the normal form (see [`normalized_numeric_parts`]).
#[must_use]
pub fn compare_normalized_numeric(left: &Value, right: &Value) -> Option<Ordering> {
    // Integers of at most 64 bits compare as themselves, held as 128 bits.
    if let (Some(left), Some(right)) = (small_integer(left), small_integer(right)) {
        let wide = |(negative, magnitude): (bool, u64)| {
            let magnitude = i128::from(magnitude);
            if negative { -magnitude } else { magnitude }
        };
        return Some(wide(left).cmp(&wide(right)));
    }
    #[cfg(feature = "decimal")]
    if let (Some(left), Some(right)) = (small_decimal(left), small_decimal(right)) {
        return Some(left.cmp(&right));
    }
    if let (Value::Float64(left), Value::Float64(right)) = (left, right) {
        return left.partial_cmp(right);
    }
    if !(left.is_numeric() && right.is_numeric()) {
        return None;
    }
    let sides = [left, right].map(Endless::of);
    if sides != [None, None] {
        let [left, right] = sides.map(|side| side.map_or(Some(Ordering::Equal), Endless::side));
        return Some(left?.cmp(&right?));
    }
    let left = normalized_numeric_parts(left).ok()?;
    let right = normalized_numeric_parts(right).ok()?;
    match (left, right) {
        (None, None) => Some(Ordering::Equal),
        (None, Some(right)) => Some(if right.negative {
            Ordering::Greater
        } else {
            Ordering::Less
        }),
        (Some(left), None) => Some(if left.negative {
            Ordering::Less
        } else {
            Ordering::Greater
        }),
        (Some(left), Some(right)) => Some(left.cmp_numeric(&right)),
    }
}

/// Signed integer parts. With `i256` enabled, signed values widen through `as_i256`;
/// without it, all signed variants fit in `i128` and the wider conversion is unnecessary.
#[cfg(feature = "i256")]
fn signed_integer_parts(value: &Value) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    let signed = value.as_i256().ok_or(NumericOrderError::UnsupportedValue)?;
    if signed == ethnum::I256::ZERO {
        return Ok(None);
    }
    Ok(Some(parts_from_digits_and_scale(
        signed.is_negative(),
        u64::try_from(signed.unsigned_abs())
            .map_or_else(|_| signed.unsigned_abs().to_string(), decimal_digits),
        0,
    )?))
}

#[cfg(not(feature = "i256"))]
fn signed_integer_parts(value: &Value) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    let signed = value.as_i128().ok_or(NumericOrderError::UnsupportedValue)?;
    if signed == 0 {
        return Ok(None);
    }
    Ok(Some(parts_from_digits_and_scale(
        signed < 0,
        u64::try_from(signed.unsigned_abs())
            .map_or_else(|_| signed.unsigned_abs().to_string(), decimal_digits),
        0,
    )?))
}

/// Unsigned integer parts. With `u256` enabled, unsigned values widen through `as_u256`;
/// without it, all unsigned variants fit in `u128`.
#[cfg(feature = "u256")]
fn unsigned_integer_parts(value: &Value) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    let unsigned = value.as_u256().ok_or(NumericOrderError::UnsupportedValue)?;
    if unsigned == ethnum::U256::ZERO {
        return Ok(None);
    }
    Ok(Some(parts_from_digits_and_scale(
        false,
        u64::try_from(unsigned).map_or_else(|_| unsigned.to_string(), decimal_digits),
        0,
    )?))
}

#[cfg(not(feature = "u256"))]
fn unsigned_integer_parts(value: &Value) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    let unsigned = value.as_u128().ok_or(NumericOrderError::UnsupportedValue)?;
    if unsigned == 0 {
        return Ok(None);
    }
    Ok(Some(parts_from_digits_and_scale(
        false,
        u64::try_from(unsigned).map_or_else(|_| unsigned.to_string(), decimal_digits),
        0,
    )?))
}

/// The decimal digits of `n`, most significant first: what `n.to_string()` gives, without the
/// formatting machinery, which costs several times as much for the integers keys mostly hold.
fn decimal_digits(n: u64) -> String {
    String::from_utf8(SmallDigits::of(n).as_bytes().to_vec()).unwrap_or_default()
}

/// The decimal digits of a `u64`, without leading zeros, kept on the stack.
#[derive(Clone, Copy, Debug)]
struct SmallDigits {
    buf: [u8; 20],
    start: usize,
}

impl SmallDigits {
    /// The digits of `n` (`"0"` for zero).
    fn of(mut n: u64) -> Self {
        let mut buf = [b'0'; 20];
        let mut start = buf.len();
        loop {
            start -= 1;
            if let Some(slot) = buf.get_mut(start) {
                *slot = b'0' + u8::try_from(n % 10).unwrap_or_default();
            }
            n /= 10;
            if n == 0 {
                break;
            }
        }
        Self { buf, start }
    }

    /// The digits, most significant first.
    fn as_bytes(&self) -> &[u8] {
        self.buf.get(self.start..).unwrap_or_default()
    }
}

/// The sign and magnitude of an integer of at most 64 bits: `normalized_numeric_parts` gives it
/// the digits of the magnitude and a point after them, which a caller can write without them.
#[must_use]
pub fn small_integer(value: &Value) -> Option<(bool, u64)> {
    let signed = |v: i64| Some((v < 0, v.unsigned_abs()));
    match *value {
        Value::Int8(v) => signed(i64::from(v)),
        Value::Int16(v) => signed(i64::from(v)),
        Value::Int32(v) => signed(i64::from(v)),
        Value::Int64(v) => signed(v),
        Value::Uint8(v) => Some((false, u64::from(v))),
        Value::Uint16(v) => Some((false, u64::from(v))),
        Value::Uint32(v) => Some((false, u64::from(v))),
        Value::Uint64(v) => Some((false, v)),
        _ => None,
    }
}

/// A decimal, or an integer of at most 64 bits as one.
#[cfg(feature = "decimal")]
fn small_decimal(value: &Value) -> Option<Decimal> {
    if let Value::Decimal(value) = value {
        return Some(*value);
    }
    let (negative, magnitude) = small_integer(value)?;
    let magnitude = Decimal::from(magnitude);
    Some(if negative { -magnitude } else { magnitude })
}

/// The parts of a number written as Rust writes a float with an exponent, like `-1.25e-3`.
fn written_parts(text: &str) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    let (negative, text) = match text.strip_prefix('-') {
        Some(text) => (true, text),
        None => (false, text),
    };
    let (significand, exponent) = text
        .split_once('e')
        .ok_or(NumericOrderError::UnsupportedValue)?;
    let exponent: i32 = exponent
        .parse()
        .map_err(|_| NumericOrderError::UnsupportedValue)?;
    let mut digits = significand.to_owned();
    digits.retain(|digit| digit != '.');
    // The point is after the first digit, which is not zero.
    Ok(Some(NormalizedNumeric {
        negative,
        digits,
        point_pos: exponent + 1,
    }))
}

/// The parts of the shortest decimal that reads back as `value`, which has a fraction.
#[cfg(feature = "f16")]
fn shortest_f16_parts(value: half::f16) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    // Five digits tell any two floats of 16 bits apart.
    let text = (0..5)
        .map(|places| format!("{:.places$e}", value.to_f64()))
        .find(|text| text.parse().map(half::f16::from_f64) == Ok(value));
    written_parts(&text.ok_or(NumericOrderError::UnsupportedValue)?)
}

fn binary_float_parts(
    negative: bool,
    fraction: u64,
    biased_exponent: u32,
    fraction_bits: u32,
    exponent_bias: i32,
) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    if let Some(parts) = small_binary_float_parts(
        negative,
        fraction,
        biased_exponent,
        fraction_bits,
        exponent_bias,
    ) {
        return parts;
    }
    binary_float_big_parts(
        negative,
        BigUint::from(fraction),
        biased_exponent,
        fraction_bits,
        exponent_bias,
    )
}

/// [`binary_float_big_parts`] in `u128`, when the exact decimal digits fit: `None` when they do
/// not. The digits and scale are the same, so the parts are: the significand's trailing zero
/// bits cancel against the scale (as many as it has), which only drops trailing zero digits
/// [`parts_from_digits_and_scale`] trims anyway. Through `BigUint`, a value's digits cost about
/// 10K instructions (`index_export_edge_inline_page_256`).
fn small_binary_float_parts(
    negative: bool,
    fraction: u64,
    biased_exponent: u32,
    fraction_bits: u32,
    exponent_bias: i32,
) -> Option<Result<Option<NormalizedNumeric>, NumericOrderError>> {
    let fraction_bits_i32 = i32::try_from(fraction_bits).ok()?;
    let (significand, exponent2) = if biased_exponent == 0 {
        (fraction, 1 - exponent_bias - fraction_bits_i32)
    } else {
        (
            fraction | 1u64.checked_shl(fraction_bits)?,
            i32::try_from(biased_exponent).ok()? - exponent_bias - fraction_bits_i32,
        )
    };
    if significand == 0 {
        return Some(Ok(None));
    }
    let (magnitude, scale) = if exponent2 >= 0 {
        let shift = u32::try_from(exponent2).ok()?;
        let magnitude = u128::from(significand).checked_shl(shift)?;
        (magnitude >> shift == u128::from(significand)).then_some((magnitude, 0))?
    } else {
        let scale = exponent2.unsigned_abs();
        let cancelled = significand.trailing_zeros().min(scale);
        let scale = scale - cancelled;
        let magnitude =
            u128::from(significand >> cancelled).checked_mul(5u128.checked_pow(scale)?)?;
        (magnitude, scale)
    };
    Some(parts_from_digits_and_scale(negative, magnitude.to_string(), scale).map(Some))
}

fn binary_float_big_parts(
    negative: bool,
    fraction: BigUint,
    biased_exponent: u32,
    fraction_bits: u32,
    exponent_bias: i32,
) -> Result<Option<NormalizedNumeric>, NumericOrderError> {
    if biased_exponent == 0 && fraction.is_zero() {
        return Ok(None);
    }

    let (significand, exponent2) = if biased_exponent == 0 {
        (
            fraction,
            1 - exponent_bias - i32::try_from(fraction_bits).unwrap(),
        )
    } else {
        (
            fraction | (BigUint::one() << usize::try_from(fraction_bits).unwrap()),
            i32::try_from(biased_exponent).unwrap()
                - exponent_bias
                - i32::try_from(fraction_bits).unwrap(),
        )
    };

    if significand.is_zero() {
        return Ok(None);
    }

    if exponent2 >= 0 {
        let magnitude = significand << usize::try_from(exponent2).unwrap();
        return Ok(Some(parts_from_digits_and_scale(
            negative,
            magnitude.to_string(),
            0,
        )?));
    }

    let scale = u32::try_from(-exponent2).map_err(|_| NumericOrderError::UnsupportedValue)?;
    let magnitude = significand * BigUint::from(5u8).pow(scale);
    Ok(Some(parts_from_digits_and_scale(
        negative,
        magnitude.to_string(),
        scale,
    )?))
}

fn parts_from_digits_and_scale(
    negative: bool,
    mut digits: String,
    mut scale: u32,
) -> Result<NormalizedNumeric, NumericOrderError> {
    let first_non_zero = digits
        .bytes()
        .position(|byte| byte != b'0')
        .ok_or(NumericOrderError::UnsupportedValue)?;
    if first_non_zero > 0 {
        digits.drain(..first_non_zero);
    }
    while scale > 0 && digits.ends_with('0') {
        digits.pop();
        scale -= 1;
    }
    let point_pos = i32::try_from(digits.len())
        .ok()
        .and_then(|len| len.checked_sub(i32::try_from(scale).ok()?))
        .ok_or(NumericOrderError::UnsupportedValue)?;
    Ok(NormalizedNumeric {
        negative,
        digits,
        point_pos,
    })
}

fn cmp_magnitude(left: &NormalizedNumeric, right: &NormalizedNumeric) -> Ordering {
    left.point_pos.cmp(&right.point_pos).then_with(|| {
        let max_len = left.digits.len().max(right.digits.len());
        for idx in 0..max_len {
            let a = left.digits.as_bytes().get(idx).copied().unwrap_or(b'0');
            let b = right.digits.as_bytes().get(idx).copied().unwrap_or(b'0');
            match a.cmp(&b) {
                Ordering::Equal => {}
                ordering => return ordering,
            }
        }
        Ordering::Equal
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `decimal_digits` writes what `to_string` does, at the ends and in between.
    #[test]
    fn decimal_digits_match_to_string() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut cases = vec![0, 1, 9, 10, 99, 100, 1_000_000, u64::MAX - 1, u64::MAX];
        for _ in 0..10_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            cases.push(state >> (state % 64));
        }
        for n in cases {
            assert_eq!(decimal_digits(n), n.to_string());
        }
    }

    /// The `u128` path gives the parts `BigUint` does, for every float it takes: random bits,
    /// subnormals, powers of two and the extremes, of both widths.
    #[test]
    fn small_float_parts_match_big_ones() {
        let check = |negative, fraction: u64, biased: u32, bits: u32, bias: i32| {
            let big = binary_float_big_parts(negative, BigUint::from(fraction), biased, bits, bias);
            if let Some(small) = small_binary_float_parts(negative, fraction, biased, bits, bias) {
                assert_eq!(small, big, "fraction {fraction:#x} exponent {biased}");
            }
        };
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let bits32 = u32::try_from(next() >> 32).unwrap();
            let value = f32::from_bits(bits32);
            if value.is_finite() {
                check(
                    value.is_sign_negative(),
                    u64::from(bits32 & 0x007f_ffff),
                    (bits32 >> 23) & 0xff,
                    23,
                    127,
                );
            }
            let bits64 = next();
            let value = f64::from_bits(bits64);
            if value.is_finite() {
                check(
                    value.is_sign_negative(),
                    bits64 & 0x000f_ffff_ffff_ffff,
                    u32::try_from((bits64 >> 52) & 0x07ff).unwrap(),
                    52,
                    1023,
                );
            }
        }
        let floats = [
            0.0,
            1.0,
            1.25,
            0.1,
            400.0,
            1e15,
            1e30,
            3.0e-5,
            f64::MAX,
            f64::MIN_POSITIVE,
            5e-324,
            2f64.powi(75),
            2f64.powi(76),
        ];
        for value in floats.into_iter().chain(floats.map(|v| -v)) {
            let bits = value.to_bits();
            check(
                value.is_sign_negative(),
                bits & 0x000f_ffff_ffff_ffff,
                u32::try_from((bits >> 52) & 0x07ff).unwrap(),
                52,
                1023,
            );
            #[expect(
                clippy::cast_possible_truncation,
                reason = "f32 cases of the same values"
            )]
            let narrow = (value as f32).to_bits();
            if f32::from_bits(narrow).is_finite() {
                check(
                    value.is_sign_negative(),
                    u64::from(narrow & 0x007f_ffff),
                    (narrow >> 23) & 0xff,
                    23,
                    127,
                );
            }
        }
    }

    #[test]
    fn common_floats_take_the_small_path() {
        for value in [1.25f64, 0.5, 400.0, 1e15, -3.75] {
            let bits = value.to_bits();
            assert!(
                small_binary_float_parts(
                    value.is_sign_negative(),
                    bits & 0x000f_ffff_ffff_ffff,
                    u32::try_from((bits >> 52) & 0x07ff).unwrap(),
                    52,
                    1023
                )
                .is_some(),
                "{value}"
            );
        }
    }
    use std::cmp::Ordering;

    #[cfg(feature = "decimal")]
    fn decimal(value: &str) -> Value {
        Value::Decimal(value.parse().expect("decimal"))
    }

    #[test]
    fn exact_numeric_comparison_preserves_large_integer_float_boundary() {
        assert_eq!(
            compare_normalized_numeric(
                &Value::Int64(9_007_199_254_740_993),
                &Value::Float64(9_007_199_254_740_992.0),
            ),
            Some(Ordering::Greater)
        );
    }

    #[cfg(all(feature = "decimal", feature = "f16"))]
    #[test]
    fn a_float_equals_the_decimal_that_it_is_written_as() {
        for text in ["0.1", "19.99", "-0.007", "3.14"] {
            let written = [
                decimal(text),
                Value::Float64(text.parse().expect("a float")),
                Value::Float32(text.parse().expect("a float")),
            ];
            for (left, right) in written
                .iter()
                .flat_map(|left| written.iter().map(move |right| (left, right)))
            {
                assert_eq!(
                    compare_normalized_numeric(left, right),
                    Some(Ordering::Equal)
                );
            }
        }
        let tenth = Value::Float16(half::f16::from_f32(0.1));
        assert_eq!(
            compare_normalized_numeric(&tenth, &decimal("0.1")),
            Some(Ordering::Equal)
        );
        // What a float is not written as is another number, however near.
        assert_eq!(
            compare_normalized_numeric(&decimal("0.10000000000000000555"), &Value::Float64(0.1)),
            Some(Ordering::Greater)
        );
    }

    /// The parts of floats next to each other, whole or not, are in their order.
    #[test]
    fn parts_keep_the_order_of_floats() {
        let parts = |value: Value| {
            normalized_numeric_parts(&value)
                .expect("finite")
                .expect("not zero")
        };
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let whole = (0..200).map(|power| 2f64.powi(power).to_bits() - 1);
        let any = (0..5_000).map(|_| next());
        for bits in whole.collect::<Vec<_>>().into_iter().chain(any) {
            let (below, above) = (f64::from_bits(bits), f64::from_bits(bits).next_up());
            if below.is_finite() && above.is_finite() && below != 0.0 && above != 0.0 {
                let (below, above) = (parts(Value::Float64(below)), parts(Value::Float64(above)));
                assert_eq!(below.cmp_numeric(&above), Ordering::Less, "{bits:#x}");
            }
            let Ok(bits) = u32::try_from(bits >> 32) else {
                continue;
            };
            let (below, above) = (f32::from_bits(bits), f32::from_bits(bits).next_up());
            if below.is_finite() && above.is_finite() && below != 0.0 && above != 0.0 {
                let (below, above) = (parts(Value::Float32(below)), parts(Value::Float32(above)));
                assert_eq!(below.cmp_numeric(&above), Ordering::Less, "{bits:#x}");
            }
        }
    }

    #[cfg(feature = "f16")]
    #[test]
    fn parts_keep_the_order_of_every_f16() {
        // From the smallest above zero to the largest.
        let parts = (1..0x7c00)
            .map(|bits| Value::Float16(half::f16::from_bits(bits)))
            .map(|value| normalized_numeric_parts(&value).expect("finite"));
        let parts: Vec<_> = parts.map(|parts| parts.expect("not zero")).collect();
        for pair in parts.windows(2) {
            let [below, above] = pair else { continue };
            assert_eq!(below.cmp_numeric(above), Ordering::Less);
        }
    }

    #[cfg(all(feature = "decimal", feature = "f16"))]
    #[test]
    fn exact_numeric_comparison_orders_mixed_float_int_decimal_values() {
        let values = [
            Value::Float64(-1.5),
            Value::Int64(-1),
            Value::Float64(-0.0),
            Value::Int64(0),
            Value::Float32(0.0),
            decimal("0.5"),
            Value::Int64(1),
            Value::Float16(half::f16::from_f32(1.5)),
        ];
        for pair in values.windows(2) {
            let ordering = compare_normalized_numeric(&pair[0], &pair[1]);
            if matches!(
                (&pair[0], &pair[1]),
                (Value::Float64(_), Value::Int64(0)) | (Value::Int64(0), Value::Float32(_))
            ) {
                assert_eq!(ordering, Some(Ordering::Equal));
            } else {
                assert_eq!(ordering, Some(Ordering::Less));
            }
        }
    }

    #[test]
    fn exact_numeric_comparison_handles_subnormal_float() {
        assert_eq!(
            compare_normalized_numeric(&Value::Float64(f64::MIN_POSITIVE / 2.0), &Value::Int64(0)),
            Some(Ordering::Greater)
        );
    }

    /// Values in ascending order, those in one list being equal.
    fn ascending() -> Vec<Vec<Value>> {
        let of = |double: f64, single: f32| {
            vec![
                Value::Float64(double),
                Value::Float32(single),
                #[cfg(feature = "f16")]
                Value::Float16(half::f16::from_f32(single)),
                #[cfg(feature = "f128")]
                Value::Float128(f128::from(double)),
                #[cfg(feature = "f256")]
                Value::Float256(f256::f256::from(double)),
            ]
        };
        vec![
            of(f64::NEG_INFINITY, f32::NEG_INFINITY),
            vec![Value::Float64(f64::MIN)],
            vec![Value::Int128(i128::MIN)],
            vec![Value::Int64(-1), Value::Float32(-1.0)],
            vec![Value::Int64(0), Value::Float64(-0.0)],
            #[cfg(feature = "decimal")]
            vec![decimal("0.5"), Value::Float64(0.5)],
            vec![Value::Uint128(u128::MAX)],
            vec![Value::Float64(f64::MAX)],
            of(f64::INFINITY, f32::INFINITY),
        ]
    }

    #[test]
    fn infinities_are_past_every_number_and_equal_to_themselves() {
        let ascending = ascending();
        for (at, left) in ascending.iter().enumerate() {
            for (of, right) in ascending.iter().enumerate() {
                for (left, right) in left.iter().flat_map(|l| right.iter().map(move |r| (l, r))) {
                    let ordering = compare_normalized_numeric(left, right);
                    assert_eq!(ordering, Some(at.cmp(&of)), "{left:?} {right:?}");
                }
            }
        }
    }

    #[test]
    fn nan_and_what_is_no_number_compare_with_nothing() {
        let odd = [
            Value::Float64(f64::NAN),
            Value::Float32(-f32::NAN),
            Value::Text("1".into()),
        ];
        for odd in &odd {
            for value in ascending().iter().flatten().chain([odd]) {
                assert_eq!(compare_normalized_numeric(odd, value), None, "{value:?}");
                assert_eq!(compare_normalized_numeric(value, odd), None, "{value:?}");
            }
        }
    }

    #[cfg(all(feature = "f128", feature = "decimal"))]
    #[test]
    fn exact_numeric_comparison_supports_float128() {
        assert_eq!(
            compare_normalized_numeric(&Value::Float128(1.5f128), &decimal("1.5")),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_normalized_numeric(&Value::Float128(1.5f128), &decimal("2.0")),
            Some(Ordering::Less)
        );
    }

    #[cfg(all(feature = "f256", feature = "decimal"))]
    #[test]
    fn exact_numeric_comparison_supports_float256() {
        assert_eq!(
            compare_normalized_numeric(
                &Value::Float256("1.5".parse::<f256::f256>().expect("f256")),
                &decimal("1.5"),
            ),
            Some(Ordering::Equal)
        );
        assert_eq!(
            compare_normalized_numeric(
                &Value::Float256("1.5".parse::<f256::f256>().expect("f256")),
                &decimal("2.0"),
            ),
            Some(Ordering::Less)
        );
    }

    /// Small integers compare by value without their parts, as their parts compare.
    #[test]
    fn small_integers_compare_as_their_parts() {
        let values = [
            Value::Int64(i64::MIN),
            Value::Int64(-1_000),
            Value::Int8(-7),
            Value::Int32(0),
            Value::Uint8(0),
            Value::Uint16(7),
            Value::Int64(1_000),
            Value::Uint64(u64::MAX),
            Value::Int64(i64::MAX),
            Value::Uint64(1 << 63),
        ];
        for left in &values {
            for right in &values {
                let slow = |value: &Value| normalized_numeric_parts(value).ok().flatten();
                let expected = match (slow(left), slow(right)) {
                    (None, None) => Ordering::Equal,
                    (None, Some(r)) => {
                        if r.negative {
                            Ordering::Greater
                        } else {
                            Ordering::Less
                        }
                    }
                    (Some(l), None) => {
                        if l.negative {
                            Ordering::Less
                        } else {
                            Ordering::Greater
                        }
                    }
                    (Some(l), Some(r)) => l.cmp_numeric(&r),
                };
                assert_eq!(
                    compare_normalized_numeric(left, right),
                    Some(expected),
                    "{left:?} {right:?}"
                );
            }
        }
    }
}
