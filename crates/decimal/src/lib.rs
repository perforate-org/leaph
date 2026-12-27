//! The `DECIMAL` of Gleaph and Oleaph: at most 38 digits, at most 38 of them after the point.
//!
//! Three rules hold everywhere:
//!
//! - **One form for each number.** `1.50` is `1.5`, and zero has no sign. Equal decimals are equal
//!   in every representation ([`Decimal::to_bytes`], [`Decimal::to_key`], text), so replicas that
//!   agree on a number agree on its bytes. How many digits to *show* belongs to a column's type:
//!   see [`Decimal::shown`].
//! - **One rounding.** An operation yields the decimal nearest to the exact result, and a tie goes
//!   away from zero.
//! - **No panic and no wrap.** What does not fit is an error.
//!
//! The crate depends on nothing, so that a canister can carry it cheaply.

#![no_std]

#[cfg(test)]
extern crate std;

mod arithmetic;
mod bytes;
mod float;
mod key;
#[cfg(kani)]
mod proofs;
mod sum;
mod text;
mod wide;

pub use bytes::ValueBytes;
pub use key::{Key, Sign, read_number_key, write_number_key};
pub use sum::Sum;
pub use text::{ParseError, Shown};

use core::cmp::Ordering;
use core::fmt;

use wide::{END, U256, digit_count, mul, pow10};

/// A number `mantissa / 10^scale` of at most [`DIGITS`](Self::DIGITS) digits.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Decimal {
    /// Below `10^38` in magnitude, and no multiple of ten unless `scale` is zero.
    mantissa: i128,
    /// At most 38; zero if `mantissa` is.
    scale: u8,
}

/// Why an operation has no result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a result has too many digits or a divisor is zero, and a caller tells the two apart"
)]
pub enum ArithmeticError {
    /// The result has more than 38 digits before the point.
    Overflow,
    /// The divisor is zero.
    DivisionByZero,
}

impl fmt::Display for ArithmeticError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Overflow => "decimal overflow",
            Self::DivisionByZero => "division by zero",
        })
    }
}

impl core::error::Error for ArithmeticError {}

/// An integer of more than 38 digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooWide(());

impl fmt::Display for TooWide {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("integer has more than 38 digits")
    }
}

impl core::error::Error for TooWide {}

/// A decimal that an integer type does not have, as it has a fraction or is out of range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotInteger(());

impl fmt::Display for NotInteger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("decimal is no integer of that type")
    }
}

impl core::error::Error for NotInteger {}

impl Decimal {
    /// How many digits a decimal has at most, and how many of them after the point.
    pub const DIGITS: u32 = 38;
    /// Zero.
    pub const ZERO: Self = Self {
        mantissa: 0,
        scale: 0,
    };

    /// `mantissa / 10^scale`, or `None` if either is beyond 38 digits.
    ///
    /// ```
    /// use leaph_decimal::Decimal;
    /// assert_eq!(Decimal::new(150, 2), Decimal::new(15, 1));
    /// ```
    #[must_use]
    pub fn new(mantissa: i128, scale: u32) -> Option<Self> {
        (scale <= Self::DIGITS && mantissa.unsigned_abs() < END)
            .then(|| Self::canonical(Sign::of(mantissa), mantissa.unsigned_abs(), scale))
    }

    /// The number without its point: `125` of `1.25`.
    #[must_use]
    pub const fn mantissa(self) -> i128 {
        self.mantissa
    }

    /// How many digits follow the point; the last of them is not zero.
    #[must_use]
    pub fn scale(self) -> u32 {
        self.scale.into()
    }

    /// Whether this is zero.
    #[must_use]
    pub const fn is_zero(self) -> bool {
        self.mantissa == 0
    }

    /// Whether this is below zero.
    #[must_use]
    pub const fn is_negative(self) -> bool {
        self.mantissa < 0
    }

    /// Whether `DECIMAL(precision, scale)` holds this number unchanged.
    #[must_use]
    pub fn fits(self, precision: u64, scale: u64) -> bool {
        let whole = digit_count(self.mantissa.unsigned_abs()).saturating_sub(self.scale());
        u64::from(self.scale()) <= scale
            && precision
                .checked_sub(scale)
                .is_some_and(|most| u64::from(whole) <= most)
    }
}

/// Every integer of these types has a decimal.
macro_rules! from_integers {
    ($($integer:ty),+) => {$(
        impl From<$integer> for Decimal {
            fn from(value: $integer) -> Self {
                Self {
                    mantissa: value.into(),
                    scale: 0,
                }
            }
        }
    )+};
}

from_integers!(i8, i16, i32, i64, u8, u16, u32, u64);

/// Integers are what a decimal is exactly, or not at all: [`Decimal::trunc`] and
/// [`Decimal::round`] say what becomes of a fraction.
macro_rules! into_integers {
    ($($integer:ty),+) => {$(
        impl TryFrom<Decimal> for $integer {
            type Error = NotInteger;

            fn try_from(value: Decimal) -> Result<Self, NotInteger> {
                let whole = (value.scale == 0).then_some(value.mantissa);
                whole
                    .and_then(|whole| Self::try_from(whole).ok())
                    .ok_or(NotInteger(()))
            }
        }
    )+};
}

into_integers!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

impl TryFrom<i128> for Decimal {
    type Error = TooWide;

    fn try_from(value: i128) -> Result<Self, TooWide> {
        Self::new(value, 0).ok_or(TooWide(()))
    }
}

impl TryFrom<u128> for Decimal {
    type Error = TooWide;

    fn try_from(value: u128) -> Result<Self, TooWide> {
        i128::try_from(value)
            .map_err(|_| TooWide(()))
            .and_then(Self::try_from)
    }
}

impl PartialOrd for Decimal {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Decimal {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        if self.scale == other.scale || self.mantissa.signum() != other.mantissa.signum() {
            return self.mantissa.cmp(&other.mantissa);
        }
        let (a, b) = (self.mantissa.unsigned_abs(), other.mantissa.unsigned_abs());
        let magnitudes = if self.scale < other.scale {
            mul(a, pow10(other.scale() - self.scale())).cmp(&U256::from(b))
        } else {
            U256::from(a).cmp(&mul(b, pow10(self.scale() - other.scale())))
        };
        if self.is_negative() {
            magnitudes.reverse()
        } else {
            magnitudes
        }
    }
}
