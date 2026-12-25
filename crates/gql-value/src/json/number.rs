//! Numbers of any size and as many digits as were written.

use std::cmp::Ordering;
use std::fmt;

use super::{Kind, put as put_value};

/// The longest number written without an exponent has this many digits before its point, as in
/// JavaScript.
const PLAIN: i64 = 21;
/// And at most this many zeros after it before the first other digit.
const ZEROS: i64 = 6;

/// A number in a [`Json`](super::Json): shown without an exponent if it is at least a millionth
/// and has no more than 21 digits before its point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Number<'a>(Kept<'a>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kept<'a> {
    Integer(i64),
    /// One that is no integer of 64 bits.
    Decimal(&'a str),
}

impl<'a> Number<'a> {
    /// It, if it is an integer of 64 bits.
    #[must_use]
    pub const fn to_i64(self) -> Option<i64> {
        match self.0 {
            Kept::Integer(value) => Some(value),
            Kept::Decimal(_) => None,
        }
    }

    pub(super) fn integer(rest: &[u8]) -> Self {
        let sign = rest
            .last()
            .map_or(0, |last| if *last < 0x80 { 0 } else { 0xff });
        let mut whole = [sign; 8];
        whole
            .iter_mut()
            .zip(rest)
            .for_each(|(whole, kept)| *whole = *kept);
        Self(Kept::Integer(i64::from_le_bytes(whole)))
    }

    pub(super) const fn decimal(digits: &'a str) -> Self {
        Self(Kept::Decimal(digits))
    }
}

impl fmt::Display for Number<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Kept::Integer(value) => write!(f, "{value}"),
            Kept::Decimal(digits) => f.write_str(digits),
        }
    }
}

/// By what they say, exactly.
impl Ord for Number<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        if let (Kept::Integer(one), Kept::Integer(other)) = (self.0, other.0) {
            return one.cmp(&other);
        }
        let (one, other) = (self.to_string(), other.to_string());
        match (Spelt::read(&one), Spelt::read(&other)) {
            (Some(one), Some(other)) => one.cmp(&other),
            (one, other) => one.is_some().cmp(&other.is_some()),
        }
    }
}

impl PartialOrd for Number<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Which side of 0 a number is on.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    Below,
    Zero,
    Above,
}

/// A number as its digits after `0.`, without zeros at either end, by a power of ten.
#[derive(PartialEq, Eq)]
struct Spelt {
    side: Side,
    power: i64,
    digits: String,
}

impl Spelt {
    /// The number that `text` spells by the grammar of JSON.
    fn read(text: &str) -> Option<Self> {
        let (side, rest) = match text.strip_prefix('-') {
            Some(rest) => (Side::Below, rest),
            None => (Side::Above, text),
        };
        let (rest, exponent) = match rest.split_once(['e', 'E']) {
            Some((rest, exponent)) => (rest, power(exponent)?),
            None => (rest, 0),
        };
        let (whole, fraction) = match rest.split_once('.') {
            Some((_, "")) => return None,
            Some(parts) => parts,
            None => (rest, ""),
        };
        let is_grammatical = !whole.is_empty()
            && (whole == "0" || !whole.starts_with('0'))
            && [whole, fraction]
                .concat()
                .bytes()
                .all(|digit| digit.is_ascii_digit());
        if !is_grammatical {
            return None;
        }
        let all = [whole, fraction].concat();
        let digits = all.trim_start_matches('0');
        let zeros = i64::try_from(all.len().checked_sub(digits.len())?).ok()?;
        let digits = digits.trim_end_matches('0').to_owned();
        if digits.is_empty() {
            return Some(Self {
                side: Side::Zero,
                power: 0,
                digits,
            });
        }
        let power = exponent
            .checked_add(i64::try_from(whole.len()).ok()?)?
            .checked_sub(zeros)?;
        Some(Self {
            side,
            power,
            digits,
        })
    }

    /// It as an integer of 64 bits.
    fn integer(&self) -> Option<i64> {
        let length = i64::try_from(self.digits.len()).ok()?;
        let zeros = usize::try_from(self.power.checked_sub(length)?).ok()?;
        // One of 20 digits is too large for 64 bits.
        if self.power > 19 {
            return None;
        }
        let sign = if self.side == Side::Below { "-" } else { "" };
        let zeros = "0".repeat(zeros);
        if self.side == Side::Zero {
            return Some(0);
        }
        format!("{sign}{}{zeros}", self.digits).parse().ok()
    }
}

/// The exponent that `text` spells.
fn power(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let is_grammatical = !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit());
    let power: i32 = is_grammatical.then(|| text.parse().ok())??;
    Some(i64::from(power))
}

impl fmt::Display for Spelt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.digits.as_str();
        if self.side == Side::Zero {
            return f.write_str("0");
        }
        if self.side == Side::Below {
            f.write_str("-")?;
        }
        if (1..=PLAIN).contains(&self.power) {
            let before = usize::try_from(self.power).unwrap_or(digits.len());
            return match digits.split_at_checked(before) {
                Some((whole, fraction)) if !fraction.is_empty() => write!(f, "{whole}.{fraction}"),
                _ => write!(f, "{digits:0<before$}"),
            };
        }
        if (1 - ZEROS..=0).contains(&self.power) {
            let zeros = usize::try_from(self.power.unsigned_abs()).unwrap_or(0);
            return write!(f, "0.{}{digits}", "0".repeat(zeros));
        }
        let (first, others) = digits.split_at_checked(1).unwrap_or((digits, ""));
        let point = if others.is_empty() { "" } else { "." };
        let exponent = self.power.saturating_sub(1);
        write!(f, "{first}{point}{others}e{exponent:+}")
    }
}

impl Ord for Spelt {
    fn cmp(&self, other: &Self) -> Ordering {
        let size = || (self.power, &self.digits).cmp(&(other.power, &other.digits));
        self.side.cmp(&other.side).then_with(|| match self.side {
            Side::Below => size().reverse(),
            Side::Zero => Ordering::Equal,
            Side::Above => size(),
        })
    }
}

impl PartialOrd for Spelt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Writes the number that `text` spells to `out`, if it spells one.
pub(super) fn put(text: &str, out: &mut Vec<u8>) -> Option<()> {
    let spelt = Spelt::read(text)?;
    if let Some(value) = spelt.integer() {
        put_value(Kind::Integer, shortest(&value.to_le_bytes()), out);
    } else {
        put_value(Kind::Decimal, spelt.to_string().as_bytes(), out);
    }
    Some(())
}

/// `bytes` without those at the end that the sign of the others says.
fn shortest(mut bytes: &[u8]) -> &[u8] {
    while let Some((last, rest)) = bytes.split_last() {
        let sign = rest
            .last()
            .map_or(0, |last| if *last < 0x80 { 0 } else { 0xff });
        if *last != sign {
            break;
        }
        bytes = rest;
    }
    bytes
}

/// Whether `rest` is an integer as [`put`] writes it.
pub(super) fn is_integer(rest: &[u8]) -> bool {
    rest.len() <= 8 && shortest(rest) == rest
}

/// Whether `rest` is another number as [`put`] writes it.
pub(super) fn is_decimal(rest: &[u8]) -> bool {
    let text = std::str::from_utf8(rest).ok();
    let spelt = text.and_then(Spelt::read);
    spelt.is_some_and(|spelt| spelt.integer().is_none() && Some(spelt.to_string().as_str()) == text)
}
