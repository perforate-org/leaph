//! [`Uuid`], the 128 bits of RFC 9562.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

/// A universally unique identifier. Two sort as their bytes do, which is as their texts do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(
    feature = "rkyv",
    derive(rkyv::Archive, rkyv::Serialize, rkyv::Deserialize)
)]
pub struct Uuid([u8; 16]);

/// A text says no [`Uuid`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not 32 hexadecimal digits in the groups of a UUID")]
#[non_exhaustive]
pub struct NotUuid;

impl Uuid {
    /// The one of these bytes, whatever its version.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// Its bytes.
    #[must_use]
    pub const fn into_bytes(self) -> [u8; 16] {
        self.0
    }

    /// One of version 4: `random` but for the six bits that say so.
    #[must_use]
    pub const fn random(random: [u8; 16]) -> Self {
        let bits = u128::from_be_bytes(random);
        Self::of(bits, 4)
    }

    /// One of version 7, made `since` after 1970: to the 4096th of a millisecond, as `PostgreSQL`
    /// has it. It sorts after those made before, and the last 62 bits of `random` tell it from
    /// those made at once.
    #[must_use]
    pub fn timely(since: Duration, random: [u8; 16]) -> Self {
        let millis = since.as_millis() & ((1 << 48) - 1);
        let rest = u128::from(since.subsec_nanos() % 1_000_000) * 4096 / 1_000_000;
        let random = u128::from_be_bytes(random) & ((1 << 62) - 1);
        Self::of((millis << 80) | (rest << 64) | random, 7)
    }

    /// `bits`, with those that say `version` and the variant of RFC 9562 in their places.
    const fn of(bits: u128, version: u128) -> Self {
        let kept = bits & !(0xf << 76) & !(0b11 << 62);
        Self((kept | (version << 76) | (0b10 << 62)).to_be_bytes())
    }
}

/// As RFC 9562 writes it: five groups of lower-case digits.
impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, byte) in self.0.iter().enumerate() {
            if matches!(place, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// Also in upper case, in braces, and with a hyphen after any four digits or none, as
/// `PostgreSQL` reads it.
impl FromStr for Uuid {
    type Err = NotUuid;

    fn from_str(text: &str) -> Result<Self, NotUuid> {
        let braced = text.strip_prefix('{').map(|text| text.strip_suffix('}'));
        let text = braced.unwrap_or(Some(text)).ok_or(NotUuid)?;
        let (mut bits, mut digits) = (0_u128, 0_u32);
        let mut is_grouped = true;
        for letter in text.chars() {
            if letter == '-' && !is_grouped && digits < 32 && digits.is_multiple_of(4) {
                is_grouped = true;
                continue;
            }
            let digit = letter.to_digit(16).ok_or(NotUuid)?;
            digits += 1;
            if digits > 32 {
                return Err(NotUuid);
            }
            bits = (bits << 4) | u128::from(digit);
            is_grouped = false;
        }
        if digits == 32 {
            Ok(Self(bits.to_be_bytes()))
        } else {
            Err(NotUuid)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{NotUuid, Uuid};

    const TEXT: &str = "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11";

    #[test]
    fn a_uuid_is_read_as_postgresql_reads_it() {
        let uuid: Uuid = TEXT.parse().unwrap();
        assert_eq!(uuid.to_string(), TEXT);
        assert_eq!(uuid.into_bytes()[..3], [0xa0, 0xee, 0xbc]);
        assert_eq!(Uuid::from_bytes(uuid.into_bytes()), uuid);
        for other in [
            "A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11",
            "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}",
            "a0eebc999c0b4ef8bb6d6bb9bd380a11",
            "a0ee-bc99-9c0b-4ef8-bb6d-6bb9-bd38-0a11",
            "{a0eebc99-9c0b4ef8-bb6d6bb9-bd380a11}",
        ] {
            assert_eq!(other.parse(), Ok(uuid), "{other}");
        }
        for other in [
            "",
            "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a1",
            "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a112",
            "a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11-",
            "-a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            "a0eebc99--9c0b-4ef8-bb6d-6bb9bd380a11",
            "a0-eebc999c0b4ef8bb6d6bb9bd380a11",
            "{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
            "g0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11",
        ] {
            assert_eq!(other.parse::<Uuid>(), Err(NotUuid), "{other}");
        }
    }

    #[test]
    fn a_new_uuid_says_its_version_and_keeps_the_rest() {
        let ones = "ffffffff-ffff-4fff-bfff-ffffffffffff";
        assert_eq!(Uuid::random([0xff; 16]).to_string(), ones);
        let nothing = "00000000-0000-4000-8000-000000000000";
        assert_eq!(Uuid::random([0; 16]).to_string(), nothing);
        // That of RFC 9562, appendix A.6.
        let since = Duration::new(1_645_557_742, 797_608);
        let mut random = [0xff; 16];
        random[8..].copy_from_slice(&[0x18, 0xc4, 0xdc, 0x0c, 0x0c, 0x07, 0x39, 0x8f]);
        let timely = Uuid::timely(since, random);
        assert_eq!(timely.to_string(), "017f22e2-79b0-7cc3-98c4-dc0c0c07398f");
        for later in [245, 1_000_000, 1_000_000_000] {
            let later = since + Duration::from_nanos(later);
            assert!(timely < Uuid::timely(later, [0; 16]), "{later:?}");
        }
    }
}
