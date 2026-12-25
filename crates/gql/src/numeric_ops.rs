//! Numeric operator evaluation for [`Value`].

use crate::Value;
use crate::ast::{BinaryOp, UnaryOp};
#[cfg(feature = "decimal")]
use crate::types::Decimal;
#[cfg(feature = "i256")]
use crate::types::Int256;
#[cfg(feature = "u256")]
use crate::types::Uint256;
use crate::types::{narrow_signed, narrow_unsigned};
#[cfg(feature = "decimal")]
use leaph_decimal::ArithmeticError;
#[cfg(feature = "decimal")]
use num_bigint::BigUint;
#[cfg(feature = "decimal")]
use num_traits::CheckedDiv;
use std::ops::Rem;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumericOpError {
    InvalidOperand,
    DivisionByZero,
    Overflow,
    NonFinite,
    /// Operand is numeric but cannot be represented in the required form (e.g. decimal→float,
    /// wide int→float, or `f256` string roundtrip).
    UnsupportedConversion,
}

pub fn eval_unary_numeric(op: UnaryOp, value: Value) -> Result<Value, NumericOpError> {
    match op {
        UnaryOp::Pos => {
            if value == Value::Null || value.is_numeric() {
                Ok(value)
            } else {
                Err(NumericOpError::InvalidOperand)
            }
        }
        UnaryOp::Neg => eval_neg(value),
    }
}

pub fn eval_abs_numeric(value: Value) -> Result<Value, NumericOpError> {
    if value == Value::Null {
        return Ok(Value::Null);
    }
    match value {
        #[cfg(feature = "decimal")]
        Value::Decimal(value) => Ok(Value::Decimal(value.abs())),
        #[cfg(feature = "f16")]
        Value::Float16(value) => finite_float16(half::f16::from_f32(value.to_f32().abs())),
        Value::Float32(value) => finite_float32(value.abs()),
        Value::Float64(value) => finite_float64(value.abs()),
        #[cfg(feature = "f128")]
        Value::Float128(value) => finite_float128(value.abs()),
        #[cfg(feature = "f256")]
        Value::Float256(value) => finite_float256(value.abs()),
        #[cfg(feature = "i256")]
        Value::Int256(value) => value
            .0
            .checked_abs()
            .map(|value| Value::Int256(Int256::new(value)))
            .ok_or(NumericOpError::Overflow),
        value if value.is_signed_int() => {
            let width = value.int_width().unwrap_or(128);
            value
                .as_i128()
                .and_then(i128::checked_abs)
                .and_then(|value| narrow_signed_min_width(value, width))
                .ok_or(NumericOpError::Overflow)
        }
        #[cfg(feature = "u256")]
        Value::Uint256(value) => Ok(Value::Uint256(value)),
        value if value.is_unsigned_int() => Ok(value),
        _ => Err(NumericOpError::InvalidOperand),
    }
}

pub fn eval_binary_numeric(
    left: Value,
    op: BinaryOp,
    right: Value,
) -> Result<Value, NumericOpError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }

    #[cfg(feature = "decimal")]
    if (matches!(left, Value::Decimal(_)) || matches!(right, Value::Decimal(_)))
        && (left.is_float() || right.is_float())
    {
        return eval_float_binary(left, op.into(), right);
    }

    #[cfg(feature = "decimal")]
    if matches!(left, Value::Decimal(_)) || matches!(right, Value::Decimal(_)) {
        return eval_decimal_binary(left, op, right);
    }

    if left.is_any_int() && right.is_any_int() {
        return eval_integer_binary(left, op, right);
    }

    if left.is_float() || right.is_float() {
        return eval_float_binary(left, op.into(), right);
    }

    Err(NumericOpError::InvalidOperand)
}

/// `FLOOR(value)`: the largest whole number that is no larger, of the type of `value`.
pub fn eval_floor_numeric(value: Value) -> Result<Value, NumericOpError> {
    match value {
        #[cfg(feature = "decimal")]
        Value::Decimal(value) => Ok(Value::Decimal(value.floor())),
        #[cfg(feature = "f16")]
        Value::Float16(value) => finite_float16(half::f16::from_f32(value.to_f32().floor())),
        Value::Float32(value) => finite_float32(value.floor()),
        Value::Float64(value) => finite_float64(value.floor()),
        #[cfg(feature = "f128")]
        Value::Float128(value) => finite_float128(libm::floorf128(value)),
        #[cfg(feature = "f256")]
        Value::Float256(value) => finite_float256(value.floor()),
        value if value == Value::Null || value.is_any_int() => Ok(value),
        _ => Err(NumericOpError::InvalidOperand),
    }
}

/// `CEIL(value)`: the smallest whole number that is no smaller, of the type of `value`.
pub fn eval_ceil_numeric(value: Value) -> Result<Value, NumericOpError> {
    match value {
        #[cfg(feature = "decimal")]
        Value::Decimal(value) => Ok(Value::Decimal(value.ceil())),
        #[cfg(feature = "f16")]
        Value::Float16(value) => finite_float16(half::f16::from_f32(value.to_f32().ceil())),
        Value::Float32(value) => finite_float32(value.ceil()),
        Value::Float64(value) => finite_float64(value.ceil()),
        #[cfg(feature = "f128")]
        Value::Float128(value) => finite_float128(libm::ceilf128(value)),
        #[cfg(feature = "f256")]
        Value::Float256(value) => finite_float256(value.ceil()),
        value if value == Value::Null || value.is_any_int() => Ok(value),
        _ => Err(NumericOpError::InvalidOperand),
    }
}

/// `MOD(left, right)`: what is left of `left` after `right` is taken from it a whole number of
/// times, with the sign of `left`. Its type is that of a sum of the two.
pub fn eval_mod_numeric(left: Value, right: Value) -> Result<Value, NumericOpError> {
    if left == Value::Null || right == Value::Null {
        return Ok(Value::Null);
    }
    if left.is_any_int() && right.is_any_int() {
        return eval_integer_part(&left, Part::Rest, &right);
    }
    #[cfg(feature = "decimal")]
    if !left.is_float() && !right.is_float() {
        let (left, right) = (value_to_decimal(&left)?, value_to_decimal(&right)?);
        return Ok(Value::Decimal(left.checked_rem(right)?));
    }
    if right.is_numeric() && right.as_f64() == Some(0.0) {
        return Err(NumericOpError::DivisionByZero);
    }
    eval_float_binary(left, FloatOp::Rem, right)
}

/// How often `right`, an integer, goes into `left`, another, towards zero: `7 / 2` is `3`.
///
/// # Errors
///
/// [`NumericOpError::DivisionByZero`] when `right` is zero, [`NumericOpError::InvalidOperand`]
/// for what is no integer, and [`NumericOpError::Overflow`] where no integer has room.
pub fn eval_integer_quotient(left: &Value, right: &Value) -> Result<Value, NumericOpError> {
    if !left.is_any_int() || !right.is_any_int() {
        return Err(NumericOpError::InvalidOperand);
    }
    eval_integer_part(left, Part::Quotient, right)
}

/// What is asked of a division of integers.
#[derive(Clone, Copy)]
enum Part {
    /// How often the one goes into the other.
    Quotient,
    /// What is left then.
    Rest,
}

fn eval_integer_part(left: &Value, part: Part, right: &Value) -> Result<Value, NumericOpError> {
    let width = max_int_width(left, right);
    if let (Some(left), Some(right)) = (left.as_u128(), right.as_u128()) {
        let found = match part {
            Part::Quotient => left.checked_div(right),
            Part::Rest => left.checked_rem(right),
        };
        let found = found.ok_or(NumericOpError::DivisionByZero)?;
        return narrow_unsigned_min_width(found, width).ok_or(NumericOpError::Overflow);
    }
    if let (Some(left), Some(right)) = (signed_i128(left), signed_i128(right)) {
        if right == 0 {
            return Err(NumericOpError::DivisionByZero);
        }
        // What overflows is the smallest integer by -1, which divides it.
        let found = match part {
            Part::Quotient => left.checked_div(right).ok_or(NumericOpError::Overflow)?,
            Part::Rest => left.checked_rem(right).unwrap_or(0),
        };
        return narrow_signed_min_width(found, width).ok_or(NumericOpError::Overflow);
    }
    #[cfg(feature = "u256")]
    if left.is_unsigned_int()
        && right.is_unsigned_int()
        && let (Some(left), Some(right)) = (left.as_u256(), right.as_u256())
    {
        let found = match part {
            Part::Quotient => left.checked_div(right),
            Part::Rest => left.checked_rem(right),
        };
        let found = found.ok_or(NumericOpError::DivisionByZero)?;
        return Ok(Value::Uint256(Uint256::new(found)));
    }
    #[cfg(feature = "i256")]
    {
        let left = left.as_i256().ok_or(NumericOpError::Overflow)?;
        let right = right.as_i256().ok_or(NumericOpError::Overflow)?;
        if right == ethnum::I256::ZERO {
            return Err(NumericOpError::DivisionByZero);
        }
        let found = match part {
            Part::Quotient => left.checked_div(right).ok_or(NumericOpError::Overflow)?,
            Part::Rest => left.checked_rem(right).unwrap_or(ethnum::I256::ZERO),
        };
        Ok(Value::Int256(Int256::new(found)))
    }
    #[cfg(not(feature = "i256"))]
    Err(NumericOpError::Overflow)
}

fn eval_neg(value: Value) -> Result<Value, NumericOpError> {
    if value == Value::Null {
        return Ok(Value::Null);
    }
    match value {
        #[cfg(feature = "decimal")]
        Value::Decimal(value) => Ok(Value::Decimal(-value)),
        #[cfg(feature = "f16")]
        Value::Float16(value) => finite_float16(-value),
        Value::Float32(value) => finite_float32(-value),
        Value::Float64(value) => finite_float64(-value),
        #[cfg(feature = "f128")]
        Value::Float128(value) => finite_float128(-value),
        #[cfg(feature = "f256")]
        Value::Float256(value) => finite_float256(-value),
        #[cfg(feature = "i256")]
        Value::Int256(value) => value
            .0
            .checked_neg()
            .map(|value| Value::Int256(Int256::new(value)))
            .ok_or(NumericOpError::Overflow),
        value if value.is_signed_int() => {
            let width = value.int_width().unwrap_or(128);
            value
                .as_i128()
                .and_then(i128::checked_neg)
                .and_then(|value| narrow_signed_min_width(value, width))
                .ok_or(NumericOpError::Overflow)
        }
        #[cfg(feature = "u256")]
        Value::Uint256(value) => {
            if value.0 == ethnum::U256::ZERO {
                Ok(Value::Uint256(value))
            } else {
                ethnum::I256::try_from(value.0)
                    .ok()
                    .and_then(ethnum::I256::checked_neg)
                    .map(|value| Value::Int256(Int256::new(value)))
                    .ok_or(NumericOpError::Overflow)
            }
        }
        value if value.is_unsigned_int() => {
            let unsigned = value
                .as_u128()
                .and_then(|value| i128::try_from(value).ok())
                .ok_or(NumericOpError::Overflow)?;
            narrow_signed_min_width(-unsigned, 128).ok_or(NumericOpError::Overflow)
        }
        _ => Err(NumericOpError::InvalidOperand),
    }
}

#[cfg(feature = "decimal")]
fn eval_decimal_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    let left = value_to_decimal(&left)?;
    let right = value_to_decimal(&right)?;
    let value = match op {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div => left.checked_div(right),
    };
    Ok(Value::Decimal(value?))
}

#[cfg(feature = "decimal")]
impl From<ArithmeticError> for NumericOpError {
    fn from(error: ArithmeticError) -> Self {
        match error {
            ArithmeticError::Overflow => Self::Overflow,
            ArithmeticError::DivisionByZero => Self::DivisionByZero,
        }
    }
}

/// `left / right` for integers whose quotient is not one: a decimal of as many digits as it has.
#[cfg(feature = "decimal")]
fn fractional_quotient(left: &Value, right: &Value) -> Result<Value, NumericOpError> {
    if let (Ok(left), Ok(right)) = (value_to_decimal(left), value_to_decimal(right)) {
        return Ok(Value::Decimal(left.checked_div(right)?));
    }
    let ((left_sign, left), (right_sign, right)) = sign_and_magnitude(left)
        .zip(sign_and_magnitude(right))
        .ok_or(NumericOpError::InvalidOperand)?;
    let magnitude = wide_quotient(&left, &right).ok_or(NumericOpError::Overflow)?;
    Ok(Value::Decimal(if left_sign == right_sign {
        magnitude
    } else {
        -magnitude
    }))
}

#[cfg(not(feature = "decimal"))]
fn fractional_quotient(_: &Value, _: &Value) -> Result<Value, NumericOpError> {
    Err(NumericOpError::UnsupportedConversion)
}

/// `left / right` rounded once, as [`Decimal::checked_div`] does, where either has more digits
/// than a decimal.
#[cfg(feature = "decimal")]
fn wide_quotient(left: &BigUint, right: &BigUint) -> Option<Decimal> {
    let ten = BigUint::from(10u8);
    let whole = left.checked_div(right)?;
    let whole_digits = if whole == BigUint::ZERO {
        0
    } else {
        u32::try_from(whole.to_string().len()).ok()?
    };
    let scale = Decimal::DIGITS.checked_sub(whole_digits)?;
    // Twice the quotient tells which way half a unit rounds.
    let twice = left * ten.pow(scale) * 2u8 / right;
    let units = (twice + 1u8) / 2u8;
    if units == ten.pow(Decimal::DIGITS) {
        return Decimal::new(i128::try_from(units / ten).ok()?, scale.checked_sub(1)?);
    }
    Decimal::new(i128::try_from(units).ok()?, scale)
}

/// Whether an integer is negative, and how far it is from zero.
#[cfg(feature = "decimal")]
fn sign_and_magnitude(value: &Value) -> Option<(bool, BigUint)> {
    #[cfg(feature = "i256")]
    if let Value::Int256(value) = value {
        let magnitude = value.0.unsigned_abs();
        return Some((
            value.0.is_negative(),
            BigUint::from_bytes_le(&magnitude.to_le_bytes()),
        ));
    }
    #[cfg(feature = "u256")]
    if let Value::Uint256(value) = value {
        return Some((false, BigUint::from_bytes_le(&value.0.to_le_bytes())));
    }
    match value.as_i128() {
        Some(value) => Some((value < 0, BigUint::from(value.unsigned_abs()))),
        None => value.as_u128().map(|value| (false, BigUint::from(value))),
    }
}

/// A decimal or an integer of no more digits than one as a decimal.
#[cfg(feature = "decimal")]
fn value_to_decimal(value: &Value) -> Result<Decimal, NumericOpError> {
    if let Value::Decimal(value) = value {
        return Ok(*value);
    }
    #[cfg(feature = "i256")]
    if let Value::Int256(value) = value {
        return i128::try_from(value.0)
            .ok()
            .and_then(|value| Decimal::try_from(value).ok())
            .ok_or(NumericOpError::Overflow);
    }
    #[cfg(feature = "u256")]
    if let Value::Uint256(value) = value {
        return u128::try_from(value.0)
            .ok()
            .and_then(|value| Decimal::try_from(value).ok())
            .ok_or(NumericOpError::Overflow);
    }
    if let Some(value) = value.as_i128() {
        return Decimal::try_from(value).map_err(|_| NumericOpError::Overflow);
    }
    let value = value.as_u128().ok_or(NumericOpError::InvalidOperand)?;
    Decimal::try_from(value).map_err(|_| NumericOpError::Overflow)
}

fn eval_integer_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    #[cfg(feature = "i256")]
    if matches!(left, Value::Int256(_)) || matches!(right, Value::Int256(_)) {
        return eval_i256_binary(left, op, right);
    }
    #[cfg(feature = "u256")]
    if matches!(left, Value::Uint256(_)) || matches!(right, Value::Uint256(_)) {
        if left.is_unsigned_int() && right.is_unsigned_int() {
            return eval_u256_binary(left, op, right);
        }
        #[cfg(feature = "i256")]
        {
            return eval_i256_binary(left, op, right);
        }
        #[cfg(not(feature = "i256"))]
        {
            return Err(NumericOpError::InvalidOperand);
        }
    }
    if left.is_unsigned_int() && right.is_unsigned_int() {
        return eval_u128_binary(left, op, right);
    }
    eval_i128_binary(left, op, right)
}

fn eval_i128_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    let width = max_int_width(&left, &right);
    let left_value = left;
    let right_value = right;
    let (Some(left), Some(right)) = (signed_i128(&left_value), signed_i128(&right_value)) else {
        // One is an unsigned integer of 128 bits past the signed ones.
        #[cfg(feature = "i256")]
        return eval_i256_binary(left_value, op, right_value);
        #[cfg(not(feature = "i256"))]
        return Err(NumericOpError::Overflow);
    };
    let value = match op {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div => {
            if right == 0 {
                return Err(NumericOpError::DivisionByZero);
            }
            let Some(remainder) = left.checked_rem(right) else {
                #[cfg(feature = "i256")]
                {
                    return eval_i256_binary(left_value, op, right_value);
                }
                #[cfg(not(feature = "i256"))]
                {
                    return Err(NumericOpError::Overflow);
                }
            };
            if remainder == 0 {
                return match left.checked_div(right) {
                    Some(value) => {
                        narrow_signed_min_width(value, width).ok_or(NumericOpError::Overflow)
                    }
                    #[cfg(feature = "i256")]
                    None => eval_i256_binary(left_value, op, right_value),
                    #[cfg(not(feature = "i256"))]
                    None => Err(NumericOpError::Overflow),
                };
            }
            return fractional_quotient(&left_value, &right_value);
        }
    };
    match value.and_then(|value| narrow_signed_min_width(value, width)) {
        Some(value) => Ok(value),
        #[cfg(feature = "i256")]
        None => eval_i256_binary(left_value, op, right_value),
        #[cfg(not(feature = "i256"))]
        None => Err(NumericOpError::Overflow),
    }
}

fn eval_u128_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    let width = max_int_width(&left, &right);
    let left_value = left;
    let right_value = right;
    let left = left_value.as_u128().ok_or(NumericOpError::InvalidOperand)?;
    let right = right_value
        .as_u128()
        .ok_or(NumericOpError::InvalidOperand)?;
    match op {
        BinaryOp::Add => left
            .checked_add(right)
            .and_then(|value| narrow_unsigned_min_width(value, width))
            .ok_or(NumericOpError::Overflow)
            .or_else(|_| {
                #[cfg(feature = "u256")]
                {
                    eval_u256_binary(left_value, op, right_value)
                }
                #[cfg(not(feature = "u256"))]
                {
                    Err(NumericOpError::Overflow)
                }
            }),
        BinaryOp::Sub => {
            if let Some(value) = left.checked_sub(right) {
                return narrow_unsigned_min_width(value, width).ok_or(NumericOpError::Overflow);
            }
            let value = right
                .checked_sub(left)
                .and_then(|value| i128::try_from(value).ok())
                .and_then(i128::checked_neg)
                .and_then(|value| narrow_signed_min_width(value, 128));
            value.ok_or(NumericOpError::Overflow).or_else(|_| {
                #[cfg(feature = "u256")]
                {
                    eval_u256_binary(left_value, op, right_value)
                }
                #[cfg(not(feature = "u256"))]
                {
                    Err(NumericOpError::Overflow)
                }
            })
        }
        BinaryOp::Mul => left
            .checked_mul(right)
            .and_then(|value| narrow_unsigned_min_width(value, width))
            .ok_or(NumericOpError::Overflow)
            .or_else(|_| {
                #[cfg(feature = "u256")]
                {
                    eval_u256_binary(left_value, op, right_value)
                }
                #[cfg(not(feature = "u256"))]
                {
                    Err(NumericOpError::Overflow)
                }
            }),
        BinaryOp::Div => {
            if right == 0 {
                return Err(NumericOpError::DivisionByZero);
            }
            if left % right == 0 {
                return left
                    .checked_div(right)
                    .and_then(|value| narrow_unsigned_min_width(value, width))
                    .ok_or(NumericOpError::Overflow);
            }
            fractional_quotient(&left_value, &right_value)
        }
    }
}

#[cfg(feature = "i256")]
fn eval_i256_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    let (left_value, right_value) = (left, right);
    let left = left_value.as_i256().ok_or(NumericOpError::InvalidOperand)?;
    let right = right_value
        .as_i256()
        .ok_or(NumericOpError::InvalidOperand)?;
    let value = match op {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => left.checked_sub(right),
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div => {
            if right == ethnum::I256::ZERO {
                return Err(NumericOpError::DivisionByZero);
            }
            if left.checked_rem(right) == Some(ethnum::I256::ZERO) {
                return left
                    .checked_div(right)
                    .map(|value| Value::Int256(Int256::new(value)))
                    .ok_or(NumericOpError::Overflow);
            }
            return fractional_quotient(&left_value, &right_value);
        }
    };
    value
        .map(|value| Value::Int256(Int256::new(value)))
        .ok_or(NumericOpError::Overflow)
}

#[cfg(feature = "u256")]
fn eval_u256_binary(left: Value, op: BinaryOp, right: Value) -> Result<Value, NumericOpError> {
    let (left_value, right_value) = (left, right);
    let left = left_value.as_u256().ok_or(NumericOpError::InvalidOperand)?;
    let right = right_value
        .as_u256()
        .ok_or(NumericOpError::InvalidOperand)?;
    let value = match op {
        BinaryOp::Add => left.checked_add(right),
        BinaryOp::Sub => {
            return if let Some(value) = left.checked_sub(right) {
                Ok(Value::Uint256(Uint256::new(value)))
            } else {
                let value = ethnum::I256::try_from(right - left)
                    .ok()
                    .and_then(ethnum::I256::checked_neg)
                    .map(|value| Value::Int256(Int256::new(value)));
                value.ok_or(NumericOpError::Overflow)
            };
        }
        BinaryOp::Mul => left.checked_mul(right),
        BinaryOp::Div => {
            if right == ethnum::U256::ZERO {
                return Err(NumericOpError::DivisionByZero);
            }
            if left.checked_rem(right) == Some(ethnum::U256::ZERO) {
                return left
                    .checked_div(right)
                    .map(|value| Value::Uint256(Uint256::new(value)))
                    .ok_or(NumericOpError::Overflow);
            }
            return fractional_quotient(&left_value, &right_value);
        }
    };
    value
        .map(|value| Value::Uint256(Uint256::new(value)))
        .ok_or(NumericOpError::Overflow)
}

/// What is done with two floats: a [`BinaryOp`] or the remainder.
#[derive(Clone, Copy)]
enum FloatOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

impl From<BinaryOp> for FloatOp {
    fn from(op: BinaryOp) -> Self {
        match op {
            BinaryOp::Add => Self::Add,
            BinaryOp::Sub => Self::Sub,
            BinaryOp::Mul => Self::Mul,
            BinaryOp::Div => Self::Div,
        }
    }
}

fn eval_float_binary(left: Value, op: FloatOp, right: Value) -> Result<Value, NumericOpError> {
    match max_float_rank(&left, &right) {
        #[cfg(feature = "f16")]
        Some(FloatRank::F16) => {
            let left = float16_value(&left).ok_or(NumericOpError::UnsupportedConversion)?;
            let right = float16_value(&right).ok_or(NumericOpError::UnsupportedConversion)?;
            finite_float16(apply_float_op(left, op, right, Rem::rem))
        }
        Some(FloatRank::F32) => {
            let left = float32_value(&left).ok_or(NumericOpError::UnsupportedConversion)?;
            let right = float32_value(&right).ok_or(NumericOpError::UnsupportedConversion)?;
            finite_float32(apply_float_op(left, op, right, Rem::rem))
        }
        Some(FloatRank::F64) => {
            let left = left.as_f64().ok_or(NumericOpError::UnsupportedConversion)?;
            let right = right
                .as_f64()
                .ok_or(NumericOpError::UnsupportedConversion)?;
            finite_float64(apply_float_op(left, op, right, Rem::rem))
        }
        #[cfg(feature = "f128")]
        Some(FloatRank::F128) => {
            let left = left
                .as_f128()
                .ok_or(NumericOpError::UnsupportedConversion)?;
            let right = right
                .as_f128()
                .ok_or(NumericOpError::UnsupportedConversion)?;
            finite_float128(apply_float_op(left, op, right, libm::fmodf128))
        }
        #[cfg(feature = "f256")]
        Some(FloatRank::F256) => {
            let left = left
                .as_f256()
                .ok_or(NumericOpError::UnsupportedConversion)?;
            let right = right
                .as_f256()
                .ok_or(NumericOpError::UnsupportedConversion)?;
            finite_float256(apply_float_op(left, op, right, Rem::rem))
        }
        None => Err(NumericOpError::InvalidOperand),
    }
}

/// The remainder is given apart, as `%` between two `f128` asks for a function of the C library,
/// which no wasm target has.
fn apply_float_op<T>(left: T, op: FloatOp, right: T, remainder: fn(T, T) -> T) -> T
where
    T: Copy
        + std::ops::Add<Output = T>
        + std::ops::Sub<Output = T>
        + std::ops::Mul<Output = T>
        + std::ops::Div<Output = T>,
{
    match op {
        FloatOp::Add => left + right,
        FloatOp::Sub => left - right,
        FloatOp::Mul => left * right,
        FloatOp::Div => left / right,
        FloatOp::Rem => remainder(left, right),
    }
}

fn signed_i128(value: &Value) -> Option<i128> {
    value
        .as_i128()
        .or_else(|| value.as_u128().and_then(|value| i128::try_from(value).ok()))
}

fn max_int_width(left: &Value, right: &Value) -> u16 {
    left.int_width()
        .unwrap_or(128)
        .max(right.int_width().unwrap_or(128))
}

fn narrow_signed_min_width(value: i128, min_width: u16) -> Option<Value> {
    [8, 16, 32, 64, 128]
        .into_iter()
        .find(|width| *width >= min_width && narrow_signed(value, *width).is_some())
        .and_then(|width| narrow_signed(value, width))
}

fn narrow_unsigned_min_width(value: u128, min_width: u16) -> Option<Value> {
    [8, 16, 32, 64, 128]
        .into_iter()
        .find(|width| *width >= min_width && narrow_unsigned(value, *width).is_some())
        .and_then(|width| narrow_unsigned(value, width))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FloatRank {
    #[cfg(feature = "f16")]
    F16,
    F32,
    F64,
    #[cfg(feature = "f128")]
    F128,
    #[cfg(feature = "f256")]
    F256,
}

fn max_float_rank(left: &Value, right: &Value) -> Option<FloatRank> {
    Some(float_rank(left)?.max(float_rank(right)?))
}

fn float_rank(value: &Value) -> Option<FloatRank> {
    match value {
        #[cfg(feature = "f16")]
        Value::Float16(_) => Some(FloatRank::F16),
        Value::Float32(_) => Some(FloatRank::F32),
        Value::Float64(_) => Some(FloatRank::F64),
        #[cfg(feature = "decimal")]
        Value::Decimal(_) => Some(FloatRank::F64),
        #[cfg(feature = "f128")]
        Value::Float128(_) => Some(FloatRank::F128),
        #[cfg(feature = "f256")]
        Value::Float256(_) => Some(FloatRank::F256),
        value if value.is_any_int() => {
            #[cfg(feature = "f16")]
            {
                Some(FloatRank::F16)
            }
            #[cfg(not(feature = "f16"))]
            {
                Some(FloatRank::F32)
            }
        }
        _ => None,
    }
}

fn finite_f32_from_f64(v: f64) -> Option<f32> {
    if !v.is_finite() {
        return None;
    }
    let narrowed = v as f32;
    narrowed.is_finite().then_some(narrowed)
}

#[cfg(feature = "f16")]
fn finite_f16_from_f64(v: f64) -> Option<half::f16> {
    if !v.is_finite() {
        return None;
    }
    let narrowed = half::f16::from_f64(v);
    narrowed.is_finite().then_some(narrowed)
}

#[cfg(feature = "f16")]
fn float16_value(value: &Value) -> Option<half::f16> {
    match value {
        Value::Float16(value) => value.is_finite().then_some(*value),
        value => value.as_f64().and_then(finite_f16_from_f64),
    }
}

fn float32_value(value: &Value) -> Option<f32> {
    match value {
        #[cfg(feature = "f16")]
        Value::Float16(value) => {
            let narrowed = value.to_f32();
            narrowed.is_finite().then_some(narrowed)
        }
        Value::Float32(value) => value.is_finite().then_some(*value),
        value => value.as_f64().and_then(finite_f32_from_f64),
    }
}

#[cfg(feature = "f16")]
fn finite_float16(value: half::f16) -> Result<Value, NumericOpError> {
    if value.is_finite() {
        Ok(Value::Float16(value))
    } else {
        Err(NumericOpError::NonFinite)
    }
}

fn finite_float32(value: f32) -> Result<Value, NumericOpError> {
    if value.is_finite() {
        Ok(Value::Float32(value))
    } else {
        Err(NumericOpError::NonFinite)
    }
}

fn finite_float64(value: f64) -> Result<Value, NumericOpError> {
    if value.is_finite() {
        Ok(Value::Float64(value))
    } else {
        Err(NumericOpError::NonFinite)
    }
}

#[cfg(feature = "f128")]
fn finite_float128(value: f128) -> Result<Value, NumericOpError> {
    if value.is_finite() {
        Ok(Value::Float128(value))
    } else {
        Err(NumericOpError::NonFinite)
    }
}

#[cfg(feature = "f256")]
fn finite_float256(value: f256::f256) -> Result<Value, NumericOpError> {
    if value.is_finite() {
        Ok(Value::Float256(value))
    } else {
        Err(NumericOpError::NonFinite)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widens_integer_results_without_losing_precision() {
        assert_eq!(
            eval_binary_numeric(Value::Int8(120), BinaryOp::Add, Value::Int8(10)).unwrap(),
            Value::Int16(130)
        );
        assert_eq!(
            eval_binary_numeric(Value::Uint8(250), BinaryOp::Add, Value::Uint8(10)).unwrap(),
            Value::Uint16(260)
        );
        #[cfg(feature = "i256")]
        assert_eq!(
            eval_binary_numeric(Value::Int128(i128::MAX), BinaryOp::Add, Value::Int64(1)).unwrap(),
            Value::Int256(Int256::new(ethnum::I256::from(i128::MAX) + 1))
        );
        #[cfg(not(feature = "i256"))]
        assert_eq!(
            eval_binary_numeric(Value::Int128(i128::MAX), BinaryOp::Add, Value::Int64(1)),
            Err(NumericOpError::Overflow)
        );
    }

    #[cfg(feature = "decimal")]
    #[test]
    fn returns_decimal_for_fractional_128_bit_integer_division() {
        assert_eq!(
            eval_binary_numeric(Value::Int64(1), BinaryOp::Div, Value::Int64(4)).unwrap(),
            Value::Decimal("0.25".parse::<Decimal>().unwrap())
        );
    }

    #[cfg(feature = "decimal")]
    fn decimal(text: &str) -> Value {
        Value::Decimal(text.parse().expect("a decimal"))
    }

    #[cfg(feature = "decimal")]
    #[test]
    fn integers_of_any_width_divide_to_a_decimal_rounded_once() {
        for (left, right, quotient) in [
            (Value::Int64(1), Value::Int64(4), decimal("0.25")),
            (
                Value::Int64(-2),
                Value::Int64(3),
                decimal("-0.66666666666666666666666666666666666667"),
            ),
            (
                Value::Int128(i128::MAX),
                Value::Int64(2),
                decimal("85070591730234615865843651857942052864"),
            ),
            (
                Value::Int128(i128::MAX),
                Value::Int64(-20),
                decimal("-8507059173023461586584365185794205286.4"),
            ),
            (Value::Int64(1), Value::Int128(i128::MIN), decimal("-1e-38")),
            (Value::Int64(1), Value::Uint128(u128::MAX), decimal("0")),
        ] {
            assert_eq!(
                eval_binary_numeric(left, BinaryOp::Div, right),
                Ok(quotient)
            );
        }
    }

    #[cfg(all(feature = "i256", feature = "decimal"))]
    #[test]
    fn a_wide_quotient_rounds_as_one_of_decimals_does() {
        let numbers = [1, 2, 3, 7, 60, 99, 1_000_003, i64::MAX];
        for (left, right) in numbers
            .iter()
            .flat_map(|left| numbers.map(|right| (*left, right)))
        {
            let quotient = Decimal::from(left).checked_div(Decimal::from(right));
            let magnitude = |value: i64| BigUint::from(value.unsigned_abs());
            assert_eq!(
                wide_quotient(&magnitude(left), &magnitude(right)),
                quotient.ok(),
                "{left} / {right}"
            );
        }
        let ten = BigUint::from(10u8);
        // All nines round up to a power of ten, which still has room or has none.
        let nines = ten.pow(39) - 1u8;
        assert_eq!(
            wide_quotient(&nines, &ten.pow(20)),
            "1e19".parse::<Decimal>().ok()
        );
        assert_eq!(wide_quotient(&nines, &ten), None);
    }

    #[cfg(feature = "decimal")]
    #[test]
    fn integers_too_wide_for_a_decimal_overflow() {
        let one = Value::Decimal(Decimal::from(1_i64));
        for (left, op, right) in [
            (Value::Uint128(u128::MAX), BinaryOp::Div, Value::Uint8(2)),
            (Value::Int128(i128::MAX), BinaryOp::Add, one.clone()),
            (one, BinaryOp::Mul, Value::Uint128(u128::MAX)),
        ] {
            assert_eq!(
                eval_binary_numeric(left, op, right),
                Err(NumericOpError::Overflow)
            );
        }
    }

    #[cfg(all(feature = "i256", feature = "decimal"))]
    #[test]
    fn integers_of_256_bits_divide_to_a_decimal() {
        let wide = |value: i64| Value::Int256(Int256::new(ethnum::I256::from(value)));
        assert_eq!(
            eval_binary_numeric(wide(1), BinaryOp::Div, wide(4)),
            Ok(decimal("0.25"))
        );
        assert_eq!(
            eval_binary_numeric(wide(3), BinaryOp::Add, decimal("0.5")),
            Ok(decimal("3.5"))
        );
    }

    #[test]
    fn an_integer_quotient_is_towards_zero() {
        for (left, right, quotient) in [
            (Value::Int64(-7), Value::Int32(2), Value::Int64(-3)),
            (Value::Int64(7), Value::Uint8(2), Value::Int64(3)),
            (Value::Uint8(200), Value::Uint64(7), Value::Uint64(28)),
            #[cfg(feature = "i256")]
            (
                Value::Int256(Int256::new(ethnum::I256::from(-7))),
                Value::Int64(2),
                Value::Int256(Int256::new(ethnum::I256::from(-3))),
            ),
            #[cfg(feature = "i256")]
            (
                Value::Uint256(Uint256::new(ethnum::U256::from(7_u8))),
                Value::Uint8(2),
                Value::Uint256(Uint256::new(ethnum::U256::from(3_u8))),
            ),
        ] {
            assert_eq!(eval_integer_quotient(&left, &right), Ok(quotient));
        }
        for (left, right, refused) in [
            (
                Value::Int64(1),
                Value::Int64(0),
                NumericOpError::DivisionByZero,
            ),
            (
                Value::Uint8(1),
                Value::Uint8(0),
                NumericOpError::DivisionByZero,
            ),
            (
                Value::Int128(i128::MIN),
                Value::Int64(-1),
                NumericOpError::Overflow,
            ),
            (
                Value::Int64(1),
                Value::Float64(1.0),
                NumericOpError::InvalidOperand,
            ),
            (
                Value::Float64(1.0),
                Value::Int64(1),
                NumericOpError::InvalidOperand,
            ),
        ] {
            assert_eq!(eval_integer_quotient(&left, &right), Err(refused));
        }
    }

    #[test]
    fn mod_is_exact_and_has_the_sign_of_the_left() {
        for (left, right, rest) in [
            (
                Value::Int64(16_777_217),
                Value::Int64(100_000_000),
                Value::Int64(16_777_217),
            ),
            (Value::Int64(-7), Value::Int32(3), Value::Int64(-1)),
            (Value::Uint8(200), Value::Uint64(7), Value::Uint64(4)),
            (Value::Int64(7), Value::Uint8(4), Value::Int64(3)),
            (Value::Int128(i128::MIN), Value::Int64(-1), Value::Int128(0)),
            (Value::Float64(7.5), Value::Int64(2), Value::Float64(1.5)),
            #[cfg(feature = "decimal")]
            (decimal("-7.5"), Value::Int64(2), decimal("-1.5")),
            #[cfg(feature = "i256")]
            (
                Value::Uint128(u128::MAX),
                Value::Int64(-10),
                Value::Int256(Int256::new(ethnum::I256::from(5))),
            ),
            (Value::Null, Value::Int64(0), Value::Null),
        ] {
            assert_eq!(eval_mod_numeric(left, right), Ok(rest));
        }
        for zero in [
            Value::Int64(0),
            Value::Uint8(0),
            Value::Float64(0.0),
            #[cfg(feature = "decimal")]
            decimal("0"),
        ] {
            assert_eq!(
                eval_mod_numeric(Value::Uint8(1), zero),
                Err(NumericOpError::DivisionByZero)
            );
        }
        assert_eq!(
            eval_mod_numeric(Value::Int64(1), Value::Bool(true)),
            Err(NumericOpError::InvalidOperand)
        );
    }

    #[test]
    fn floor_and_ceil_keep_the_type_and_every_digit() {
        for (value, floor, ceil) in [
            (
                Value::Int64(i64::MAX),
                Value::Int64(i64::MAX),
                Value::Int64(i64::MAX),
            ),
            (
                Value::Float64(-1e40),
                Value::Float64(-1e40),
                Value::Float64(-1e40),
            ),
            (
                Value::Float32(1.5),
                Value::Float32(1.0),
                Value::Float32(2.0),
            ),
            #[cfg(feature = "decimal")]
            (
                decimal("-1234567890123456789012.5"),
                decimal("-1234567890123456789013"),
                decimal("-1234567890123456789012"),
            ),
            (Value::Null, Value::Null, Value::Null),
        ] {
            assert_eq!(eval_floor_numeric(value.clone()), Ok(floor));
            assert_eq!(eval_ceil_numeric(value), Ok(ceil));
        }
        assert_eq!(
            eval_floor_numeric(Value::Bool(true)),
            Err(NumericOpError::InvalidOperand)
        );
    }

    #[cfg(feature = "f128")]
    #[test]
    fn preserves_float128_width() {
        assert_eq!(
            eval_binary_numeric(
                Value::Float128(1.5f128),
                BinaryOp::Add,
                Value::Float128(2.25f128),
            )
            .unwrap(),
            Value::Float128(3.75f128)
        );
    }

    #[cfg(feature = "f128")]
    #[test]
    fn rounds_and_divides_float128() {
        // One more than 2^64, and a half: a 64-bit float has neither.
        let value = 18_446_744_073_709_551_617.5f128;
        let whole = |value| Ok(Value::Float128(value));
        assert_eq!(
            eval_floor_numeric(Value::Float128(-value)),
            whole(-18_446_744_073_709_551_618f128)
        );
        assert_eq!(
            eval_ceil_numeric(Value::Float128(value)),
            whole(18_446_744_073_709_551_618f128)
        );
        assert_eq!(
            eval_mod_numeric(Value::Float128(-value), Value::Float128(2f128)),
            whole(-1.5f128)
        );
    }

    #[cfg(all(feature = "f256", feature = "decimal"))]
    #[test]
    fn promotes_decimal_and_float256_to_float256() {
        assert_eq!(
            eval_binary_numeric(
                Value::Decimal("1.25".parse::<Decimal>().unwrap()),
                BinaryOp::Add,
                Value::Float256("2.25".parse::<f256::f256>().unwrap()),
            )
            .unwrap(),
            Value::Float256("3.5".parse::<f256::f256>().unwrap())
        );
    }

    #[test]
    fn float32_value_rejects_f64_overflow() {
        assert!(float32_value(&Value::Float64(1e40)).is_none());
    }

    #[cfg(feature = "f16")]
    #[test]
    fn float16_value_rejects_f64_overflow() {
        assert!(float16_value(&Value::Float64(1e40)).is_none());
    }

    #[test]
    fn float32_value_rejects_non_finite_float32() {
        assert!(float32_value(&Value::Float32(f32::INFINITY)).is_none());
    }
}
