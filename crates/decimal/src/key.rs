//! The form for index keys, whose bytes sort as the numbers do.
//!
//! Zero is `0x80`. For any other number `0.d1 d2 d3 … * 100^power`, each `d` a pair of digits:
//!
//! - the first byte is `0xC0 + power`, for a power of -62 to 62. Decimals need -18 to 19; floats
//!   go farther out, and beyond 62 the byte is `0xFF` (or `0x81`, for a small number) and the power
//!   follows, plus `2^23`, in three bytes, the highest first;
//! - each pair is the byte `2 * d + 1`, and the last pair `2 * d`, so that a number sorts before
//!   the longer ones that begin with it and no key begins with another;
//! - a negative number has every bit of all that turned over.
//!
//! This is close to `SQLite` 4's encoding, which `CockroachDB` follows too.

use crate::Decimal;
use crate::arithmetic::ends_in_zero;
use crate::wide::{END, LowFirst, digit_count, pow10};

const ZERO: u8 = 0x80;
/// The first byte of a number from 0.01 to 1.
const MIDDLE: i32 = 0xC0;
/// How far from the middle a power may be to share the first byte.
const NEAR: i32 = 62;
const FAR_ABOVE: u8 = 0xFF;
const FAR_BELOW: u8 = 0x81;
/// What makes a far power positive.
const FAR_BIAS: i32 = 1 << 23;

/// Which side of zero a number is on. Zero counts as [`Plus`](Self::Plus).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a number has no third sign")]
pub enum Sign {
    /// Zero and above.
    Plus,
    /// Below zero.
    Minus,
}

impl Sign {
    #[inline]
    pub(crate) const fn of(mantissa: i128) -> Self {
        if mantissa < 0 {
            Self::Minus
        } else {
            Self::Plus
        }
    }

    /// The sign of a product.
    #[inline]
    pub(crate) fn times(self, other: Self) -> Self {
        if self == other {
            Self::Plus
        } else {
            Self::Minus
        }
    }

    /// What every byte of a key is combined with.
    const fn mask(self) -> u8 {
        match self {
            Self::Plus => 0,
            Self::Minus => 0xFF,
        }
    }
}

/// The index key of one decimal.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    bytes: [u8; Decimal::MAX_KEY],
    len: usize,
}

impl Key {
    /// The bytes themselves.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

impl AsRef<[u8]> for Key {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

/// The power of 100, for a number `0.d… * 10^point`.
fn power_of(point: i32) -> i32 {
    (point + 1).div_euclid(2)
}

impl Decimal {
    /// The most bytes that [`to_key`](Self::to_key) writes: 38 digits may start within a pair.
    pub const MAX_KEY: usize = 21;

    /// Bytes that sort as the numbers do, and of which none begin with those of another number.
    #[must_use]
    #[inline]
    pub fn to_key(self) -> Key {
        let mut bytes = [0; Self::MAX_KEY];
        let [first, rest @ ..] = &mut bytes;
        let magnitude = self.mantissa.unsigned_abs();
        let count = i32::try_from(digit_count(magnitude)).unwrap_or(0);
        if count == 0 {
            *first = ZERO;
            return Key { bytes, len: 1 };
        }
        let point = count - i32::from(self.scale);
        let power = power_of(point);
        *first = u8::try_from(MIDDLE + power).unwrap_or(FAR_ABOVE);
        // The pairs line up with the point: one may have a zero ahead of the first digit, and one
        // a zero behind the last.
        let digits = 2 * power - point + count;
        let pairs = usize::try_from((digits + 1) / 2).unwrap_or(0);
        let mut slots = rest.iter_mut().take(pairs).rev();
        let magnitude = if digits % 2 == 0 {
            magnitude
        } else {
            if let Some(slot) = slots.next() {
                let last = LowFirst::<10>::new(magnitude).digit();
                *slot = 2 * (10 * last) + 1;
            }
            magnitude / 10
        };
        let mut low_first = LowFirst::<100>::new(magnitude);
        for slot in slots {
            *slot = 2 * low_first.digit() + 1;
        }
        // An integer may end in zeros, which say nothing after the power.
        let written = rest.get(..pairs).unwrap_or_default();
        let kept = written.iter().rposition(|&pair| pair != 1).unwrap_or(0);
        if let Some(last) = rest.get_mut(kept) {
            *last -= 1;
        }
        let len = kept + 2;
        let mask = self.sign().mask();
        for byte in bytes.iter_mut().take(len) {
            *byte ^= mask;
        }
        Key { bytes, len }
    }

    /// The number whose key is at the front of `bytes`, and what follows it. `None` for bytes that
    /// are no decimal's key, such as those of a float out of its range.
    #[must_use]
    #[inline]
    pub fn from_key(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&first, mut rest) = bytes.split_first()?;
        if first == ZERO {
            return Some((Self::ZERO, rest));
        }
        let sign = if first < ZERO {
            Sign::Minus
        } else {
            Sign::Plus
        };
        let power = i32::from(first ^ sign.mask()) - MIDDLE;
        // The magnitude is `magnitude * 10^part_digits + part`; 64 bits are cheaper to multiply.
        let (mut magnitude, mut part, mut part_digits) = (0u128, 0u64, 0);
        let mut digits = 0;
        loop {
            let (&byte, after) = rest.split_first()?;
            rest = after;
            let byte = byte ^ sign.mask();
            let (pair, is_last) = (byte >> 1, byte & 1 == 0);
            // The first pair and the last are not empty, and 20 pairs hold any decimal.
            if pair > 99 || digits >= 40 || (pair == 0 && (digits == 0 || is_last)) {
                return None;
            }
            // The zero that fills the last pair is no digit of the number.
            let (value, count) = if is_last && pair % 10 == 0 {
                (pair / 10, 1)
            } else {
                (pair, 2)
            };
            part = part * if count == 1 { 10 } else { 100 } + u64::from(value);
            part_digits += count;
            digits += count;
            if is_last || part_digits >= 18 {
                magnitude = magnitude
                    .checked_mul(pow10(part_digits))?
                    .checked_add(part.into())?;
                (part, part_digits) = (0, 0);
            }
            if is_last {
                break;
            }
        }
        let scale = i32::try_from(digits).ok()? - 2 * power;
        let (magnitude, scale) = if let Ok(scale) = u32::try_from(scale) {
            (magnitude, scale)
        } else {
            let zeros = scale.unsigned_abs();
            if zeros > Self::DIGITS {
                return None;
            }
            (magnitude.checked_mul(pow10(zeros))?, 0)
        };
        if magnitude >= END || scale > Self::DIGITS || (scale > 0 && ends_in_zero(magnitude)) {
            return None;
        }
        Some((Self::from_parts(sign, magnitude, scale), rest))
    }
}

/// Writes the key of any finite number `0.digits * 10^point`, such as an integer of 256 bits or the
/// exact value of a float. Equal numbers have one key, that of [`Decimal::to_key`] where a decimal
/// is equal to them.
///
/// `digits` are ASCII digits with no zero at either end, and none at all for zero.
pub fn write_number_key(sign: Sign, digits: &[u8], point: i32, out: &mut impl Extend<u8>) {
    if digits.is_empty() {
        out.extend([ZERO]);
        return;
    }
    let mask = sign.mask();
    let power = power_of(point);
    if power.abs() <= NEAR {
        out.extend(u8::try_from(MIDDLE + power).map(|first| first ^ mask));
    } else {
        let marker = if power > 0 { FAR_ABOVE } else { FAR_BELOW };
        let [_, power @ ..] = power.saturating_add(FAR_BIAS).to_be_bytes();
        out.extend([marker].into_iter().chain(power).map(|byte| byte ^ mask));
    }
    // A point within a pair puts a zero ahead of the first digit.
    let (first, rest) = if 2 * power > point {
        digits.split_at(1)
    } else {
        digits.split_at(0)
    };
    let value = |digit: Option<&u8>| digit.map_or(0, |digit| digit.wrapping_sub(b'0') % 10);
    let mut pairs = first
        .iter()
        .map(|&digit| value(Some(&digit)))
        .chain(
            rest.chunks(2)
                .map(|pair| 10 * value(pair.first()) + value(pair.get(1))),
        )
        .peekable();
    while let Some(pair) = pairs.next() {
        let more = u8::from(pairs.peek().is_some());
        out.extend([(2 * pair + more) ^ mask]);
    }
}

/// Reads the key at the front of `bytes` that [`write_number_key`] wrote: gives `digits` the digits
/// of `0.digits * 10^point`, and returns the sign, the point and what follows the key. `None` for
/// bytes that are no number's key, when `digits` may have been given some.
pub fn read_number_key<'a>(
    bytes: &'a [u8],
    digits: &mut impl Extend<u8>,
) -> Option<(Sign, i32, &'a [u8])> {
    let (&first, mut rest) = bytes.split_first()?;
    if first == ZERO {
        return Some((Sign::Plus, 0, rest));
    }
    let sign = if first < ZERO {
        Sign::Minus
    } else {
        Sign::Plus
    };
    let mask = sign.mask();
    let marker = first ^ mask;
    let (power, is_canonical) = if matches!(marker, FAR_ABOVE | FAR_BELOW) {
        let (far, after) = rest.split_first_chunk::<3>()?;
        rest = after;
        let [high, middle, low] = far.map(|byte| byte ^ mask);
        let power = i32::from_be_bytes([0, high, middle, low]) - FAR_BIAS;
        (
            power,
            power.abs() > NEAR && (power > 0) == (marker == FAR_ABOVE),
        )
    } else {
        let power = i32::from(marker) - MIDDLE;
        (power, power.abs() <= NEAR)
    };
    if !is_canonical {
        return None;
    }
    let mut point = 2 * power;
    let mut is_first = true;
    loop {
        let (&byte, after) = rest.split_first()?;
        rest = after;
        let byte = byte ^ mask;
        let (pair, is_last) = (byte >> 1, byte & 1 == 0);
        if pair > 99 || (pair == 0 && (is_first || is_last)) {
            return None;
        }
        let (tens, ones) = (pair / 10, pair % 10);
        // A zero ahead of the first digit, or after the last, is none of the number's.
        if tens == 0 && is_first {
            point -= 1;
        } else {
            digits.extend([b'0' + tens]);
        }
        if ones != 0 || !is_last {
            digits.extend([b'0' + ones]);
        }
        if is_last {
            return Some((sign, point, rest));
        }
        is_first = false;
    }
}
