//! The short form, for values: one to two bytes ahead of the magnitude.
//!
//! The first byte is the sign (1 bit), the number of bytes of the magnitude less one (4 bits), and
//! the scale (3 bits; 7 says that it is in the next byte). The magnitude follows, lowest byte first.

use crate::Decimal;
use crate::arithmetic::ends_in_zero;
use crate::key::Sign;
use crate::wide::END;

/// The scale that says to look for it in the next byte.
const NEXT_BYTE: u8 = 7;

/// The bytes of one decimal.
#[derive(Clone, Copy, Debug)]
pub struct ValueBytes {
    bytes: [u8; Decimal::MAX_BYTES],
    len: usize,
}

impl ValueBytes {
    /// The bytes themselves.
    #[must_use]
    pub fn as_slice(&self) -> &[u8] {
        self.bytes.get(..self.len).unwrap_or_default()
    }
}

impl AsRef<[u8]> for ValueBytes {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl Decimal {
    /// The most bytes that [`to_bytes`](Self::to_bytes) writes.
    pub const MAX_BYTES: usize = 18;

    /// The number in as few bytes as it needs: two for `0.5`, five for `1234567.89`.
    #[must_use]
    #[inline]
    pub fn to_bytes(self) -> ValueBytes {
        let magnitude = self.mantissa.unsigned_abs();
        // One less than the bytes in use, of which zero has one.
        let last = magnitude.checked_ilog2().unwrap_or(0) / 8;
        let sign = u8::from(self.is_negative()) << 7;
        let head = sign | u8::try_from(last << 3).unwrap_or(0);
        let mut bytes = [0; Self::MAX_BYTES];
        let start = if self.scale < NEXT_BYTE {
            let [first, rest @ ..] = &mut bytes;
            *first = head | self.scale;
            put(rest, magnitude);
            1
        } else {
            let [first, second, rest @ ..] = &mut bytes;
            *first = head | NEXT_BYTE;
            *second = self.scale;
            put(rest, magnitude);
            2
        };
        let len = start + 1 + usize::try_from(last).unwrap_or(0);
        ValueBytes { bytes, len }
    }

    /// The number at the front of `bytes`, and what follows it. `None` for bytes that no number
    /// has: each has one form only.
    #[must_use]
    #[inline]
    pub fn from_bytes(bytes: &[u8]) -> Option<(Self, &[u8])> {
        let (&head, rest) = bytes.split_first()?;
        let (scale, rest) = match head & NEXT_BYTE {
            NEXT_BYTE => {
                let (&scale, rest) = rest.split_first()?;
                if scale < NEXT_BYTE {
                    return None;
                }
                (scale, rest)
            }
            scale => (scale, rest),
        };
        let len = usize::from(head >> 3 & 15) + 1;
        let magnitude = taken(rest, len)?;
        let rest = rest.get(len..)?;
        let sign = if head >> 7 == 1 {
            Sign::Minus
        } else {
            Sign::Plus
        };
        let highest = magnitude >> (8 * (len - 1));
        let scale = u32::from(scale);
        if magnitude >= END
            || scale > Self::DIGITS
            || (len > 1 && highest == 0)
            || (magnitude == 0 && sign == Sign::Minus)
            || (scale > 0 && ends_in_zero(magnitude))
        {
            return None;
        }
        Some((Self::from_parts(sign, magnitude, scale), rest))
    }
}

fn put(to: &mut [u8], magnitude: u128) {
    if let Some(to) = to.first_chunk_mut() {
        *to = magnitude.to_le_bytes();
    }
}

/// The first `len` bytes, 1 to 16, as an integer. Most values have others after them, so one wide
/// read and a mask do: a copy of `len` bytes is a call on wasm.
#[inline]
fn taken(bytes: &[u8], len: usize) -> Option<u128> {
    if len <= 8
        && let Some(&word) = bytes.first_chunk()
    {
        return Some(u128::from(
            u64::from_le_bytes(word) & (u64::MAX >> (64 - 8 * len)),
        ));
    }
    if let Some(&words) = bytes.first_chunk() {
        return Some(u128::from_le_bytes(words) & (u128::MAX >> (128 - 8 * len)));
    }
    let bytes = bytes.get(..len)?.iter().rev();
    Some(bytes.fold(0, |above, &byte| above << 8 | u128::from(byte)))
}
