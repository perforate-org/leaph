//! The operations, all of which round as [`Decimal::nearest`] does.

use crate::key::Sign;
use crate::wide::{self, END, U256, digit_count, div_pow10, mul, pow10};
use crate::{ArithmeticError, Decimal};

/// Divides by `5^power` where that leaves no remainder: `n` is a multiple of it exactly if
/// `n * inverse`, modulo the word, is at most `most`.
struct Fives<T> {
    power: u32,
    inverse: T,
    most: T,
}

macro_rules! fives {
    ($word:ty) => {
        impl Fives<$word> {
            const fn of(power: u32) -> Self {
                let divisor = (5 as $word).pow(power);
                // Newton's iteration doubles the bits that are right; 5 * 5 = 25 = 1 (mod 8).
                let mut inverse: $word = divisor;
                let mut right = 3;
                while right < <$word>::BITS {
                    let error = (2 as $word).wrapping_sub(divisor.wrapping_mul(inverse));
                    inverse = inverse.wrapping_mul(error);
                    right *= 2;
                }
                Self {
                    power,
                    inverse,
                    most: <$word>::MAX / divisor,
                }
            }

            /// `n / 10^power` if that is an integer.
            #[inline]
            const fn tens_off(&self, n: $word) -> Option<$word> {
                if n.trailing_zeros() < self.power {
                    return None;
                }
                let quotient = n.wrapping_mul(self.inverse);
                if quotient <= self.most {
                    Some(quotient >> self.power)
                } else {
                    None
                }
            }
        }
    };
}
fives!(u64);
fives!(u128);

/// Whether `n` is a multiple of ten.
#[inline]
pub(crate) fn ends_in_zero(n: u128) -> bool {
    const FIVE: Fives<u128> = Fives::<u128>::of(1);
    match u64::try_from(n) {
        Ok(n) => n % 10 == 0,
        Err(_) => FIVE.tens_off(n).is_some(),
    }
}

/// `n / 10^scale` with no zero at the end of its fraction.
#[inline]
fn stripped(mut n: u128, mut scale: u32) -> (u128, u32) {
    const STEPS: [Fives<u128>; 6] = [
        Fives::<u128>::of(32),
        Fives::<u128>::of(16),
        Fives::<u128>::of(8),
        Fives::<u128>::of(4),
        Fives::<u128>::of(2),
        Fives::<u128>::of(1),
    ];
    if let Ok(n) = u64::try_from(n) {
        let (n, scale) = stripped_word(n, scale);
        return (n.into(), scale);
    }
    if n & 1 == 1 {
        return (n, scale);
    }
    for step in &STEPS {
        if scale >= step.power
            && let Some(quotient) = step.tens_off(n)
        {
            n = quotient;
            scale -= step.power;
        }
    }
    (n, scale)
}

/// [`stripped`] for a magnitude of 64 bits, as most are.
#[inline]
fn stripped_word(mut n: u64, mut scale: u32) -> (u64, u32) {
    const STEPS: [Fives<u64>; 5] = [
        Fives::<u64>::of(16),
        Fives::<u64>::of(8),
        Fives::<u64>::of(4),
        Fives::<u64>::of(2),
        Fives::<u64>::of(1),
    ];
    if scale == 0 || n & 1 == 1 {
        return (n, scale);
    }
    if n == 0 {
        return (0, 0);
    }
    for step in &STEPS {
        if scale >= step.power
            && let Some(quotient) = step.tens_off(n)
        {
            n = quotient;
            scale -= step.power;
        }
    }
    (n, scale)
}

/// The quotient, rounded: up from half the divisor on.
#[inline]
fn rounded((quotient, rest): (u128, u128), divisor: u128) -> u128 {
    quotient + u128::from(rest >= divisor - rest)
}

impl Decimal {
    /// `magnitude / 10^scale`, for a magnitude below `10^38` and a scale of at most 38.
    #[inline]
    pub(crate) fn canonical(sign: Sign, magnitude: u128, scale: u32) -> Self {
        let (magnitude, scale) = stripped(magnitude, scale);
        Self::from_parts(sign, magnitude, scale)
    }

    /// [`canonical`](Self::canonical) for parts that have no zero to strip.
    #[inline]
    pub(crate) fn from_parts(sign: Sign, magnitude: u128, scale: u32) -> Self {
        debug_assert!(magnitude < END && scale <= Self::DIGITS, "out of range");
        let mantissa = magnitude.cast_signed();
        Self {
            mantissa: match sign {
                Sign::Plus => mantissa,
                Sign::Minus => -mantissa,
            },
            scale: u8::try_from(scale).unwrap_or(u8::MAX),
        }
    }

    pub(crate) fn sign(self) -> Sign {
        Sign::of(self.mantissa)
    }

    /// The one rounding rule: the decimal nearest to `n / 10^scale`, a tie away from zero.
    /// `n` is below `10^76`, and the scale at most 76.
    #[inline]
    pub(crate) fn nearest(sign: Sign, n: U256, scale: u32) -> Result<Self, ArithmeticError> {
        if n.hi == 0 && n.lo < END && scale <= Self::DIGITS {
            return Ok(Self::canonical(sign, n.lo, scale));
        }
        Self::nearest_wide(sign, n, scale)
    }

    #[inline(never)]
    pub(crate) fn nearest_wide(sign: Sign, n: U256, scale: u32) -> Result<Self, ArithmeticError> {
        let excess = n.digit_count().max(scale).saturating_sub(Self::DIGITS);
        let Some(scale) = scale.checked_sub(excess) else {
            return Err(ArithmeticError::Overflow);
        };
        let magnitude = rounded(div_pow10(n, excess), pow10(excess));
        if magnitude < END {
            return Ok(Self::canonical(sign, magnitude, scale));
        }
        // Rounded up to 10^38: one digit less of the fraction, if there is one.
        scale
            .checked_sub(1)
            .map(|scale| Self::canonical(sign, END / 10, scale))
            .ok_or(ArithmeticError::Overflow)
    }

    /// `self + other`.
    ///
    /// # Errors
    ///
    /// [`Overflow`](ArithmeticError::Overflow) if the sum has over 38 digits before the point.
    #[inline]
    pub fn checked_add(self, other: Self) -> Result<Self, ArithmeticError> {
        // Two amounts of money: one scale and 64 bits.
        if self.scale == other.scale
            && let (Ok(a), Ok(b)) = (i64::try_from(self.mantissa), i64::try_from(other.mantissa))
            && let Some(sum) = a.checked_add(b)
        {
            let (magnitude, scale) = stripped_word(sum.unsigned_abs(), self.scale());
            let sign = Sign::of(sum.into());
            return Ok(Self::from_parts(sign, magnitude.into(), scale));
        }
        let (fine, coarse) = if self.scale >= other.scale {
            (self, other)
        } else {
            (other, self)
        };
        let raise = pow10(fine.scale() - coarse.scale());
        let (a, b) = (
            U256::from(fine.mantissa.unsigned_abs()),
            mul(coarse.mantissa.unsigned_abs(), raise),
        );
        let (sign, n) = if fine.sign() == coarse.sign() {
            (fine.sign(), a.plus(b))
        } else if a >= b {
            (fine.sign(), a.minus(b))
        } else {
            (coarse.sign(), b.minus(a))
        };
        Self::nearest(sign, n, fine.scale())
    }

    /// `self - other`.
    ///
    /// # Errors
    ///
    /// [`Overflow`](ArithmeticError::Overflow) if the difference has over 38 digits before the
    /// point.
    #[inline]
    pub fn checked_sub(self, other: Self) -> Result<Self, ArithmeticError> {
        self.checked_add(-other)
    }

    /// `self * other`.
    ///
    /// # Errors
    ///
    /// [`Overflow`](ArithmeticError::Overflow) if the product has over 38 digits before the point.
    #[inline]
    pub fn checked_mul(self, other: Self) -> Result<Self, ArithmeticError> {
        Self::nearest(
            self.sign().times(other.sign()),
            mul(self.mantissa.unsigned_abs(), other.mantissa.unsigned_abs()),
            self.scale() + other.scale(),
        )
    }

    /// `self / other`, to 38 digits.
    ///
    /// # Errors
    ///
    /// [`DivisionByZero`](ArithmeticError::DivisionByZero), or
    /// [`Overflow`](ArithmeticError::Overflow) if the quotient has over 38 digits before the point.
    pub fn checked_div(self, other: Self) -> Result<Self, ArithmeticError> {
        if other.is_zero() {
            return Err(ArithmeticError::DivisionByZero);
        }
        if self.is_zero() {
            return Ok(Self::ZERO);
        }
        let sign = self.sign().times(other.sign());
        let (a, b) = (self.mantissa.unsigned_abs(), other.mantissa.unsigned_abs());
        // Both raised to 38 digits, so that a / b is between 1/10 and 10.
        let (raise_a, raise_b) = (Self::DIGITS - digit_count(a), Self::DIGITS - digit_count(b));
        let (a, b) = (a * pow10(raise_a), b * pow10(raise_b));
        // The quotient is a * 10^digits / b / 10^scale, and has 38 digits before rounding.
        let digits = if a >= b { 37 } else { 38 };
        // Of the scale, the parts that raise it and those that lower it.
        let up = digits + raise_a + self.scale();
        let down = raise_b + other.scale();
        let Some(scale) = up.checked_sub(down) else {
            return Err(ArithmeticError::Overflow);
        };
        let excess = scale.saturating_sub(Self::DIGITS);
        let scale = scale - excess;
        match digits.checked_sub(excess) {
            Some(digits) => {
                let magnitude = rounded(wide::div(mul(a, pow10(digits)), b), b);
                Ok(Self::canonical(sign, magnitude, scale))
            }
            // Below one unit of the last place: from half of it on, it is one.
            None if excess == digits + 1 && U256::from(a) >= mul(b, 5) => {
                Ok(Self::from_parts(sign, 1, scale))
            }
            None => Ok(Self::ZERO),
        }
    }

    /// What is left of `self` after taking `other` as often as it fits, with the sign of `self`.
    /// It is exact.
    ///
    /// # Errors
    ///
    /// [`DivisionByZero`](ArithmeticError::DivisionByZero).
    pub fn checked_rem(self, other: Self) -> Result<Self, ArithmeticError> {
        if other.is_zero() {
            return Err(ArithmeticError::DivisionByZero);
        }
        let (a, b) = (self.mantissa.unsigned_abs(), other.mantissa.unsigned_abs());
        let magnitude = if self.scale >= other.scale {
            let divisor = mul(b, pow10(self.scale() - other.scale()));
            if divisor.hi == 0 { a % divisor.lo } else { a }
        } else {
            let U256 { hi, lo } = mul(a, pow10(other.scale() - self.scale()));
            wide::div(U256 { hi: hi % b, lo }, b).1
        };
        Ok(Self::canonical(
            self.sign(),
            magnitude,
            self.scale().max(other.scale()),
        ))
    }

    /// The number without its sign.
    #[must_use]
    pub fn abs(self) -> Self {
        Self {
            mantissa: self.mantissa.abs(),
            ..self
        }
    }

    /// The nearest decimal of at most `scale` digits after the point, a tie away from zero. It
    /// always exists: where digits are rounded away there is room for one more before the point.
    #[must_use]
    pub fn round(self, scale: u32) -> Self {
        match self.whole_and_rest(scale) {
            None => self,
            Some((parts, divisor)) => Self::canonical(self.sign(), rounded(parts, divisor), scale),
        }
    }

    /// The number without its fraction.
    #[must_use]
    pub fn trunc(self) -> Self {
        self.whole(self.sign().times(Sign::Minus))
    }

    /// The largest integer that is not above this number.
    #[must_use]
    pub fn floor(self) -> Self {
        self.whole(Sign::Minus)
    }

    /// The smallest integer that is not below this number.
    #[must_use]
    pub fn ceil(self) -> Self {
        self.whole(Sign::Plus)
    }

    /// The integer next to this number, or the number itself, in the direction of `toward`.
    fn whole(self, toward: Sign) -> Self {
        match self.whole_and_rest(0) {
            None => self,
            Some(((whole, _), _)) => {
                let away = u128::from(self.sign() == toward);
                Self::canonical(self.sign(), whole + away, 0)
            }
        }
    }

    /// The magnitude at `scale`, what that leaves over, and out of how much; `None` if this has no
    /// more digits than that. What is left over is not zero, as the last digit is not.
    fn whole_and_rest(self, scale: u32) -> Option<((u128, u128), u128)> {
        let excess = self
            .scale()
            .checked_sub(scale)
            .filter(|&excess| excess > 0)?;
        let parts = div_pow10(self.mantissa.unsigned_abs().into(), excess);
        Some((parts, pow10(excess)))
    }
}

impl core::ops::Neg for Decimal {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self {
        Self {
            mantissa: -self.mantissa,
            ..self
        }
    }
}
