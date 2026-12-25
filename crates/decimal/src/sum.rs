//! Sums that do not depend on the order of their parts.

use crate::key::Sign;
use crate::wide::{END, U256, mul, pow10};
use crate::{ArithmeticError, Decimal};

/// An exact sum: 320 bits hold `2^64` of the largest decimals at the finest scale. It rounds once,
/// when it is asked for its [`total`](Self::total) or its [`mean`](Self::mean), so the parts may
/// come in any order and be summed in any groups.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sum {
    // Two's complement, `high * 2^256 + middle * 2^128 + low`.
    low: u128,
    middle: u128,
    high: i64,
    scale: u8,
}

/// A magnitude of 320 bits.
struct Magnitude {
    low: u128,
    middle: u128,
    high: u64,
}

impl Sum {
    /// Adds one part.
    #[inline]
    pub fn add(&mut self, part: Decimal) {
        let magnitude = part.mantissa().unsigned_abs();
        let magnitude = if part.scale() < self.scale.into() {
            mul(magnitude, pow10(u32::from(self.scale) - part.scale()))
        } else {
            self.widen(part.scale);
            magnitude.into()
        };
        match part.sign() {
            Sign::Plus => self.add_words(magnitude.lo, magnitude.hi, 0),
            Sign::Minus => {
                let (low, borrow) = self.low.overflowing_sub(magnitude.lo);
                let (middle, first) = self.middle.overflowing_sub(magnitude.hi);
                let (middle, second) = middle.overflowing_sub(borrow.into());
                (self.low, self.middle) = (low, middle);
                self.high = self.high.wrapping_sub((first | second).into());
            }
        }
    }

    /// Adds a part `times` times, at the cost of a few additions.
    pub fn add_times(&mut self, part: Decimal, times: u64) {
        let mut parts = Self::default();
        parts.add(part);
        parts.widen_by(times.into());
        self.merge(parts);
    }

    /// Adds the parts of another sum.
    pub fn merge(&mut self, mut other: Self) {
        self.widen(other.scale);
        other.widen(self.scale);
        self.add_words(other.low, other.middle, other.high);
    }

    #[inline]
    fn add_words(&mut self, low: u128, middle: u128, high: i64) {
        let (low, carry) = self.low.overflowing_add(low);
        let (middle, first) = self.middle.overflowing_add(middle);
        let (middle, second) = middle.overflowing_add(carry.into());
        (self.low, self.middle) = (low, middle);
        self.high = self
            .high
            .wrapping_add(high)
            .wrapping_add((first | second).into());
    }

    /// The same sum at `scale`, if that is finer.
    #[inline]
    fn widen(&mut self, scale: u8) {
        if scale > self.scale {
            self.widen_by(pow10(u32::from(scale - self.scale)));
            self.scale = scale;
        }
    }

    #[inline(never)]
    fn widen_by(&mut self, factor: u128) {
        // Two's complement multiplies as unsigned words do, but for the top one, where a negative
        // factor counts `2^320` too much: that is a multiple of what the top word drops.
        let (low, middle) = (mul(self.low, factor), mul(self.middle, factor));
        let (sum, carry) = low.hi.overflowing_add(middle.lo);
        let top = i128::from(self.high)
            .cast_unsigned()
            .wrapping_mul(factor)
            .wrapping_add(middle.hi)
            .wrapping_add(carry.into());
        self.low = low.lo;
        self.middle = sum;
        self.high = lowest(top).cast_signed();
    }

    fn sign_and_magnitude(self) -> (Sign, Magnitude) {
        if self.high >= 0 {
            let magnitude = Magnitude {
                low: self.low,
                middle: self.middle,
                high: self.high.cast_unsigned(),
            };
            return (Sign::Plus, magnitude);
        }
        let (low, carry) = (!self.low).overflowing_add(1);
        let (middle, carry) = (!self.middle).overflowing_add(carry.into());
        let magnitude = Magnitude {
            low,
            middle,
            high: (!self.high).cast_unsigned().wrapping_add(carry.into()),
        };
        (Sign::Minus, magnitude)
    }

    /// The decimal nearest to the sum.
    ///
    /// # Errors
    ///
    /// [`Overflow`](ArithmeticError::Overflow) if the sum has over 38 digits before the point.
    pub fn total(self) -> Result<Decimal, ArithmeticError> {
        let (sign, magnitude) = self.sign_and_magnitude();
        Decimal::nearest(sign, magnitude.within_range()?, self.scale.into())
    }

    /// The decimal nearest to the sum divided by `count`. The sum itself may have more digits than
    /// a decimal.
    ///
    /// # Errors
    ///
    /// [`DivisionByZero`](ArithmeticError::DivisionByZero) if `count` is zero, and
    /// [`Overflow`](ArithmeticError::Overflow) if the mean has over 38 digits before the point,
    /// which that of `count` decimals has not.
    pub fn mean(mut self, count: u64) -> Result<Decimal, ArithmeticError> {
        if count == 0 {
            return Err(ArithmeticError::DivisionByZero);
        }
        let finest = 38;
        self.widen(finest);
        let (sign, magnitude) = self.sign_and_magnitude();
        let (quotient, rest) = magnitude.divided(count);
        let quotient = quotient.within_range()?;
        // Where the quotient loses digits, the remainder changes nothing: it is less than one of a
        // power of ten whose half is an integer.
        let up = quotient < END.into() && rest >= count - rest;
        let quotient = quotient.plus(u128::from(up).into());
        Decimal::nearest(sign, quotient, finest.into())
    }
}

impl Extend<Decimal> for Sum {
    fn extend<T: IntoIterator<Item = Decimal>>(&mut self, parts: T) {
        for part in parts {
            self.add(part);
        }
    }
}

impl FromIterator<Decimal> for Sum {
    fn from_iter<T: IntoIterator<Item = Decimal>>(parts: T) -> Self {
        let mut sum = Self::default();
        sum.extend(parts);
        sum
    }
}

impl Magnitude {
    /// This, if below `10^76`: `10^38` at the finest scale.
    fn within_range(self) -> Result<U256, ArithmeticError> {
        let n = U256 {
            hi: self.middle,
            lo: self.low,
        };
        if self.high == 0 && n < mul(END, END) {
            Ok(n)
        } else {
            Err(ArithmeticError::Overflow)
        }
    }

    /// The quotient and the remainder.
    fn divided(self, divisor: u64) -> (Self, u64) {
        let mut rest = 0;
        let mut word = |word: u64| {
            let n = u128::from(rest) << 64 | u128::from(word);
            rest = lowest(n % u128::from(divisor));
            lowest(n / u128::from(divisor))
        };
        let mut pair = |pair: u128| {
            let high = word(lowest(pair >> 64));
            u128::from(high) << 64 | u128::from(word(lowest(pair)))
        };
        let high = pair(self.high.into());
        let quotient = Self {
            high: lowest(high),
            middle: pair(self.middle),
            low: pair(self.low),
        };
        (quotient, rest)
    }
}

/// The lower 64 bits.
#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "the lower half is what is asked for"
)]
const fn lowest(n: u128) -> u64 {
    n as u64
}
