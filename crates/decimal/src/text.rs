//! Decimals as text.

use core::fmt::{self, Write as _};
use core::str::FromStr;

use crate::key::Sign;
use crate::wide::{LowFirst, digit_count, pow10};
use crate::{ArithmeticError, Decimal};

/// Why text is no decimal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a text is no number or one of too many digits, and a caller tells the two apart"
)]
pub enum ParseError {
    /// The text writes no number.
    Malformed,
    /// The number needs more than 38 digits, or more than 38 after the point.
    TooManyDigits,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Malformed => "not a decimal number",
            Self::TooManyDigits => "decimal number has more than 38 digits",
        })
    }
}

impl core::error::Error for ParseError {}

/// A number as written, `0.digits * 10^point`, with the zeros at either end set aside.
struct Written<'a> {
    sign: Sign,
    /// The digits before the point and after it.
    parts: [&'a [u8]; 2],
    /// How many zeros lead them.
    zeros: usize,
    /// How many digits there are between the zeros at either end.
    len: i64,
    point: i64,
}

impl<'a> Written<'a> {
    fn read(text: &'a str) -> Option<Self> {
        let (sign, rest) = read_sign(text.as_bytes());
        let (number, exponent) = match rest.iter().position(|byte| matches!(byte, b'e' | b'E')) {
            Some(at) => {
                let (number, exponent) = rest.split_at(at);
                (number, read_exponent(exponent.get(1..)?)?)
            }
            None => (rest, 0),
        };
        let parts = match number.iter().position(|&byte| byte == b'.') {
            Some(at) => {
                let (whole, fraction) = number.split_at(at);
                [whole, fraction.get(1..)?]
            }
            None => [number, &[]],
        };
        let digits = parts.iter().copied().flatten();
        if parts.iter().all(|part| part.is_empty()) || !digits.clone().all(u8::is_ascii_digit) {
            return None;
        }
        let zeros = digits.clone().take_while(|&&digit| digit == b'0').count();
        let after = digits
            .clone()
            .rev()
            .take_while(|&&digit| digit == b'0')
            .count();
        // Of a number of zeros alone, each is at both ends.
        let len = digits.count().saturating_sub(zeros + after);
        let whole = i64::try_from(parts.first()?.len()).ok()?;
        Some(Self {
            sign,
            parts,
            zeros,
            len: i64::try_from(len).ok()?,
            point: whole - i64::try_from(zeros).ok()? + exponent,
        })
    }

    /// The digits from the first that is not zero on.
    fn digits(&self) -> impl Iterator<Item = u8> {
        let digits = self.parts.iter().copied().flatten();
        digits.skip(self.zeros).map(|digit| digit - b'0')
    }

    /// The digit `at` places after the first.
    fn digit(&self, at: i64) -> u8 {
        let at = usize::try_from(at).ok();
        at.and_then(|at| self.digits().nth(at)).unwrap_or(0)
    }

    /// The number of the first `count` digits, at most 38, with zeros where there are fewer.
    fn first(&self, count: u32) -> u128 {
        let (mut above, mut part, mut part_digits, mut read) = (0, 0u64, 0, 0);
        for digit in self.digits().take(usize::try_from(count).unwrap_or(0)) {
            part = 10 * part + u64::from(digit);
            part_digits += 1;
            read += 1;
            if part_digits == 19 {
                above = above * pow10(part_digits) + u128::from(part);
                (part, part_digits) = (0, 0);
            }
        }
        (above * pow10(part_digits) + u128::from(part)) * pow10(count - read)
    }

    fn exactly(&self) -> Result<Decimal, ParseError> {
        if self.len == 0 {
            return Ok(Decimal::ZERO);
        }
        let scale = (self.len - self.point).max(0);
        let (scale, count) = (
            within_range(scale)?,
            within_range(self.len.max(self.point))?,
        );
        Ok(Decimal::from_parts(self.sign, self.first(count), scale))
    }

    fn rounded(&self, scale: u32) -> Result<Decimal, ParseError> {
        let count = self.point.saturating_add(scale.into());
        if self.len == 0 || self.len <= count {
            return self.exactly();
        }
        if count < 0 {
            return Ok(Decimal::ZERO);
        }
        // Whether the digit behind those that are kept rounds them up.
        let up = self.digit(count) >= 5;
        let (mut count, mut scale) = (count, scale);
        // More digits than a decimal has fit only if rounding leaves zeros at their end.
        while count > Decimal::DIGITS.into() {
            count -= 1;
            scale = scale.checked_sub(1).ok_or(ParseError::TooManyDigits)?;
            if self.digit(count) != if up { 9 } else { 0 } {
                return Err(ParseError::TooManyDigits);
            }
        }
        let magnitude = self.first(within_range(count)?) + u128::from(up);
        Decimal::nearest(self.sign, magnitude.into(), scale)
            .map_err(|_: ArithmeticError| ParseError::TooManyDigits)
    }
}

fn within_range(count: i64) -> Result<u32, ParseError> {
    u32::try_from(count)
        .ok()
        .filter(|&count| count <= Decimal::DIGITS)
        .ok_or(ParseError::TooManyDigits)
}

fn read_sign(text: &[u8]) -> (Sign, &[u8]) {
    match text {
        [b'-', rest @ ..] => (Sign::Minus, rest),
        [b'+', rest @ ..] => (Sign::Plus, rest),
        _ => (Sign::Plus, text),
    }
}

/// The exponent, no farther out than any that says more.
fn read_exponent(text: &[u8]) -> Option<i64> {
    const FARTHEST: i64 = 1 << 40;
    let (sign, digits) = read_sign(text);
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let exponent = digits.iter().fold(0, |above, digit| {
        (10 * above + i64::from(digit - b'0')).min(FARTHEST)
    });
    Some(match sign {
        Sign::Plus => exponent,
        Sign::Minus => -exponent,
    })
}

impl FromStr for Decimal {
    type Err = ParseError;

    /// The number that `text` writes, exactly: `-12.50`, `.5`, `1.5e-3`.
    fn from_str(text: &str) -> Result<Self, ParseError> {
        Written::read(text).ok_or(ParseError::Malformed)?.exactly()
    }
}

impl Decimal {
    /// The number that `text` writes, rounded once to at most `scale` digits after the point. The
    /// text may have any number of digits.
    ///
    /// # Errors
    ///
    /// [`Malformed`](ParseError::Malformed), or [`TooManyDigits`](ParseError::TooManyDigits) if
    /// what is left after rounding still has more than 38.
    pub fn parse_rounded(text: &str, scale: u32) -> Result<Self, ParseError> {
        Written::read(text)
            .ok_or(ParseError::Malformed)?
            .rounded(scale.min(Self::DIGITS))
    }

    /// This number with at least `scale` digits after the point, as a column of
    /// `DECIMAL(p, scale)` shows it: `1.5` as `1.50`.
    ///
    /// ```
    /// use leaph_decimal::Decimal;
    /// assert_eq!(Decimal::from(3i64).shown(2).to_string(), "3.00");
    /// ```
    #[must_use]
    pub fn shown(self, scale: u32) -> Shown {
        Shown {
            number: self,
            scale,
        }
    }
}

/// The most characters of a decimal without its sign: `0.` and 38 digits.
const LONGEST: usize = 40;

/// The digits and the point of a magnitude.
struct Characters {
    buffer: [u8; LONGEST],
    start: usize,
}

impl Characters {
    fn of(number: Decimal) -> Self {
        let mut buffer = [b'0'; LONGEST];
        let mut start = LONGEST;
        let magnitude = number.mantissa.unsigned_abs();
        let scale = number.scale();
        let mut digits = LowFirst::<10>::new(magnitude);
        let mut slots = buffer.iter_mut().rev();
        for place in 0..digit_count(magnitude).max(scale + 1) {
            if place == scale
                && place > 0
                && let Some(slot) = slots.next()
            {
                *slot = b'.';
                start -= 1;
            }
            if let Some(slot) = slots.next() {
                *slot = b'0' + digits.digit();
                start -= 1;
            }
        }
        Self { buffer, start }
    }

    fn as_str(&self) -> &str {
        let characters = self.buffer.get(self.start..).unwrap_or_default();
        str::from_utf8(characters).unwrap_or_default()
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad_integral(!self.is_negative(), "", Characters::of(*self).as_str())
    }
}

impl fmt::Debug for Decimal {
    /// The number as [`Display`](fmt::Display) writes it, as an integer's is.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// A decimal as a column shows it: see [`Decimal::shown`].
#[derive(Clone, Copy, Debug)]
pub struct Shown {
    number: Decimal,
    scale: u32,
}

impl fmt::Display for Shown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.number.is_negative() {
            f.write_char('-')?;
        }
        f.write_str(Characters::of(self.number).as_str())?;
        if self.number.scale() == 0 && self.scale > 0 {
            f.write_char('.')?;
        }
        (self.number.scale()..self.scale).try_for_each(|_| f.write_char('0'))
    }
}
