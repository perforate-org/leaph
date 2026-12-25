//! Magnitudes of 256 bits, as wide as the product of two decimals.

#![expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "the halves of a word are what this module works with, some of it in const functions"
)]

use core::cmp::Ordering;

/// `10^38`: the first magnitude that no decimal has.
pub(crate) const END: u128 = 10u128.pow(38);

const POW10: [u128; 39] = {
    let mut table = [1u128; 39];
    let mut rest: &mut [u128] = &mut table;
    let mut power = 1u128;
    while let [first, after @ ..] = rest {
        *first = power;
        // The entry after 10^38 does not exist.
        power = power.wrapping_mul(10);
        rest = after;
    }
    table
};

/// `10^k` for `k` at most 38.
#[inline]
pub(crate) fn pow10(k: u32) -> u128 {
    static TABLE: [u128; 39] = POW10;
    debug_assert!(k <= 38, "10^{k} is out of the table");
    TABLE.get(k as usize).copied().unwrap_or(END)
}

/// `hi * 2^128 + lo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct U256 {
    pub(crate) hi: u128,
    pub(crate) lo: u128,
}

impl From<u128> for U256 {
    #[inline]
    fn from(lo: u128) -> Self {
        Self { hi: 0, lo }
    }
}

impl PartialOrd for U256 {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for U256 {
    #[inline]
    fn cmp(&self, other: &Self) -> Ordering {
        (self.hi, self.lo).cmp(&(other.hi, other.lo))
    }
}

impl U256 {
    /// The sum, below `2^256`.
    #[inline]
    pub(crate) fn plus(self, other: Self) -> Self {
        let (lo, carry) = self.lo.overflowing_add(other.lo);
        Self {
            hi: self
                .hi
                .wrapping_add(other.hi)
                .wrapping_add(u128::from(carry)),
            lo,
        }
    }

    /// The difference; `other` is not larger.
    #[inline]
    pub(crate) fn minus(self, other: Self) -> Self {
        let (lo, borrow) = self.lo.overflowing_sub(other.lo);
        Self {
            hi: self
                .hi
                .wrapping_sub(other.hi)
                .wrapping_sub(u128::from(borrow)),
            lo,
        }
    }

    /// How many decimal digits this has, if below `10^76`; 0 for 0.
    #[inline]
    pub(crate) fn digit_count(self) -> u32 {
        if self.hi == 0 {
            return digit_count(self.lo);
        }
        let guess = digits_below(256 - self.hi.leading_zeros());
        let power = match guess.checked_sub(38) {
            None | Some(0) => Self::from(pow10(guess)),
            Some(over) => mul(END, pow10(over.min(38))),
        };
        guess + u32::from(self >= power)
    }
}

/// How many decimal digits `n` has; 0 for 0.
#[inline]
pub(crate) fn digit_count(n: u128) -> u32 {
    if n == 0 {
        return 0;
    }
    let guess = digits_below(128 - n.leading_zeros());
    guess + u32::from(n >= pow10(guess))
}

/// The digits of a number of `bits` bits, or one fewer: `bits * log10(2)` rounded down.
#[inline]
fn digits_below(bits: u32) -> u32 {
    (bits * 1233) >> 12
}

/// The product, exactly.
#[inline]
pub(crate) const fn mul(a: u128, b: u128) -> U256 {
    let (a1, a0) = ((a >> 64) as u64, a as u64);
    let (b1, b0) = ((b >> 64) as u64, b as u64);
    if a1 == 0 && b1 == 0 {
        return U256 {
            hi: 0,
            lo: a0 as u128 * b0 as u128,
        };
    }
    let p00 = a0 as u128 * b0 as u128;
    let p01 = a0 as u128 * b1 as u128;
    let p10 = a1 as u128 * b0 as u128;
    let p11 = a1 as u128 * b1 as u128;
    let mid = (p00 >> 64) + (p01 as u64 as u128) + (p10 as u64 as u128);
    U256 {
        lo: (mid << 64) | (p00 as u64 as u128),
        hi: p11 + (p01 >> 64) + (p10 >> 64) + (mid >> 64),
    }
}

/// What dividing by one power of ten needs: the divisor shifted until its top bit is set, how far,
/// and `floor((2^256 - 1) / divisor) - 2^128`.
#[derive(Clone, Copy)]
struct Reciprocal {
    divisor: u128,
    shift: u32,
    inverse: u128,
}

impl Reciprocal {
    const fn of(divisor: u128) -> Self {
        let shift = divisor.leading_zeros();
        let divisor = divisor << shift;
        // (!divisor : !0) / divisor, bit by bit.
        let mut rest = !divisor;
        let mut inverse = 0u128;
        let mut bit = 0;
        while bit < 128 {
            let top = rest >> 127;
            rest = (rest << 1) | 1;
            inverse <<= 1;
            if top == 1 || rest >= divisor {
                rest = rest.wrapping_sub(divisor);
                inverse |= 1;
            }
            bit += 1;
        }
        Self {
            divisor,
            shift,
            inverse,
        }
    }

    const fn all() -> [Self; 39] {
        let mut table = [Self::of(1); 39];
        let mut rest: &mut [Self] = &mut table;
        let mut powers: &[u128] = &POW10;
        while let ([first, after @ ..], [power, larger @ ..]) = (rest, powers) {
            *first = Self::of(*power);
            rest = after;
            powers = larger;
        }
        table
    }
}

/// `n / 10^k` and the remainder, for `k` at most 38 and `n.hi < 10^k`.
///
/// Möller and Granlund, "Improved division by invariant integers", algorithm 4.
#[inline]
pub(crate) fn div_pow10(n: U256, k: u32) -> (u128, u128) {
    static TABLE: [Reciprocal; 39] = Reciprocal::all();
    debug_assert!(k <= 38 && n.hi < pow10(k), "the quotient exceeds 128 bits");
    let Some(&Reciprocal {
        divisor,
        shift,
        inverse,
    }) = TABLE.get(k as usize)
    else {
        return (0, 0);
    };
    let n = shifted_left(n, shift);
    let guess = mul(inverse, n.hi).plus(n);
    let mut quotient = guess.hi.wrapping_add(1);
    let mut rest = n.lo.wrapping_sub(quotient.wrapping_mul(divisor));
    if rest > guess.lo {
        quotient = quotient.wrapping_sub(1);
        rest = rest.wrapping_add(divisor);
    }
    if rest >= divisor {
        quotient = quotient.wrapping_add(1);
        rest -= divisor;
    }
    (quotient, rest >> shift)
}

/// `n * 2^shift`, below `2^256`, for `shift` below 128.
#[inline]
fn shifted_left(n: U256, shift: u32) -> U256 {
    if shift == 0 {
        return n;
    }
    U256 {
        hi: (n.hi << shift) | (n.lo >> (128 - shift)),
        lo: n.lo << shift,
    }
}

/// `n / divisor` and the remainder, for `n.hi < divisor`.
///
/// Knuth's algorithm D on 32-bit digits, whose steps divide 64-bit integers: one instruction each
/// on wasm too.
pub(crate) fn div(n: U256, divisor: u128) -> (u128, u128) {
    debug_assert!(n.hi < divisor, "the quotient exceeds 128 bits");
    if n.hi == 0
        && let (Ok(n), Ok(divisor)) = (u64::try_from(n.lo), u64::try_from(divisor))
    {
        return (u128::from(n / divisor), u128::from(n % divisor));
    }
    if let Ok(divisor) = u32::try_from(divisor) {
        let divisor = u64::from(divisor);
        let mut rest = n.hi as u64;
        let mut quotient = 0u128;
        for place in [96, 64, 32, 0] {
            let part = (rest << 32) | u64::from((n.lo >> place) as u32);
            quotient = (quotient << 32) | u128::from(part / divisor);
            rest = part % divisor;
        }
        return (quotient, u128::from(rest));
    }
    let shift = divisor.leading_zeros();
    let divisor = divisor << shift;
    let U256 {
        hi: mut rest,
        lo: low,
    } = shifted_left(n, shift);
    let top = (divisor >> 96) as u64;
    let second = u64::from((divisor >> 64) as u32);
    let mut quotient = 0u128;
    for place in [96, 64, 32, 0] {
        // The next digit is that of `rest * 2^32 + next`, and `rest < divisor`.
        let next = (low >> place) as u32;
        let head = (rest >> 64) as u64;
        let mut digit = (head / top).min(u64::from(u32::MAX));
        let mut over = head - digit * top;
        while over >> 32 == 0 && digit * second > (over << 32 | u64::from((rest >> 32) as u32)) {
            digit -= 1;
            over += top;
        }
        // `digit * divisor` in 160 bits; the digit is at most one too large.
        let part_low = u128::from(divisor as u64) * u128::from(digit);
        let part_high = (divisor >> 64) * u128::from(digit) + (part_low >> 64);
        let taken_low = part_high << 64 | u128::from(part_low as u64);
        let taken_top = (part_high >> 64) as u64;
        let (left, borrow) = (rest << 32 | u128::from(next)).overflowing_sub(taken_low);
        let left_top = ((rest >> 96) as u64)
            .wrapping_sub(taken_top)
            .wrapping_sub(u64::from(borrow));
        rest = if left_top >> 63 == 1 {
            digit -= 1;
            left.wrapping_add(divisor)
        } else {
            left
        };
        quotient = quotient << 32 | u128::from(digit);
    }
    (quotient, rest >> shift)
}

/// The digits of a magnitude in base `10^DIGITS`, the lowest first, and then zeros without end.
/// It divides 64-bit integers, which is much cheaper than dividing `u128` for each digit.
pub(crate) struct LowFirst<const BASE: u64> {
    above: u128,
    part: u64,
    /// How many digits of `part` are still to come, unless `above` is zero.
    left: u32,
}

impl<const BASE: u64> LowFirst<BASE> {
    /// The largest power of the base within 64 bits, and which one it is.
    const PART: (u64, u32) = {
        let mut power = BASE;
        let mut count = 1;
        while let Some(more) = power.checked_mul(BASE) {
            power = more;
            count += 1;
        }
        (power, count)
    };

    pub(crate) fn new(magnitude: u128) -> Self {
        Self {
            above: magnitude,
            part: 0,
            left: 0,
        }
    }

    /// The next digit, below `BASE`, which is at most 100.
    #[inline]
    pub(crate) fn digit(&mut self) -> u8 {
        if self.left == 0 && self.above != 0 {
            if let Ok(last) = u64::try_from(self.above) {
                // The digits of `last` and the zeros above it need no count.
                (self.part, self.above, self.left) = (last, 0, 0);
            } else {
                let (size, count) = Self::PART;
                self.part = (self.above % u128::from(size)) as u64;
                self.above /= u128::from(size);
                self.left = count;
            }
        }
        self.left = self.left.saturating_sub(1);
        let digit = (self.part % BASE) as u8;
        self.part /= BASE;
        digit
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use num_bigint::BigUint;
    use proptest::prelude::*;
    use std::string::ToString as _;

    fn big(n: U256) -> BigUint {
        (BigUint::from(n.hi) << 128u32) + n.lo
    }

    /// Any magnitude, with those near a power of two or ten, and full of ones, far more often than
    /// chance has them.
    fn magnitude() -> impl Strategy<Value = u128> {
        prop_oneof![
            any::<u128>(),
            (any::<u128>(), 0..128u32).prop_map(|(n, by)| n >> by),
            (0..128u32).prop_map(|by| 1 << by),
            (0..128u32).prop_map(|by| u128::MAX << by),
            (0..=38u32, 0..3u128).prop_map(|(k, less)| pow10(k).saturating_sub(less)),
            Just(0),
            Just(u128::MAX),
        ]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(5_000))]

        #[test]
        fn a_product_is_exact(a in magnitude(), b in magnitude()) {
            prop_assert_eq!(big(mul(a, b)), BigUint::from(a) * b);
        }

        #[test]
        fn a_quotient_and_its_remainder_make_the_number(
            hi in magnitude(), lo in magnitude(), divisor in magnitude(), k in 0..=38u32,
        ) {
            if divisor != 0 {
                let n = U256 { hi: hi % divisor, lo };
                let (quotient, rest) = div(n, divisor);
                prop_assert!(rest < divisor);
                prop_assert_eq!(mul(quotient, divisor).plus(rest.into()), n);
            }
            let n = U256 { hi: hi % pow10(k), lo };
            let (quotient, rest) = div_pow10(n, k);
            prop_assert!(rest < pow10(k));
            prop_assert_eq!(mul(quotient, pow10(k)).plus(rest.into()), n);
        }

        #[test]
        fn digits_are_counted(a in magnitude(), b in 0..END) {
            let count = |n: &BigUint| if *n == BigUint::ZERO { 0 } else { n.to_string().len() };
            prop_assert_eq!(digit_count(a) as usize, count(&a.into()));
            let n = mul(a % END, b);
            prop_assert_eq!(n.digit_count() as usize, count(&big(n)));
        }

        #[test]
        fn digits_come_lowest_first(n in magnitude()) {
            let (mut ones, mut pairs) = (LowFirst::<10>::new(n), LowFirst::<100>::new(n));
            let mut rest = n;
            for _ in 0..21 {
                let (low, high) = (ones.digit(), ones.digit());
                prop_assert_eq!(u128::from(low + 10 * high), rest % 100);
                prop_assert_eq!(u128::from(pairs.digit()), rest % 100);
                rest /= 100;
            }
        }
    }
}
