//! How long a datetime is written: in 8 bytes where they reach it, in 12 beyond.
//!
//! A datetime is held as seconds and nanoseconds since 1970, 12 bytes. The nanoseconds alone, in
//! an `i64`, reach from 1677-09-21 to 2262-04-11, where nearly every datetime lies. The binary
//! format and the index keys write those in 8 bytes and only the others in 12.
//!
//! Every datetime has one form: a value's bytes are the same wherever it is written, so they can be
//! hashed and compared, and a reader refuses the other form.

const NANOS_PER_SECOND: u32 = 1_000_000_000;

/// A moment of a datetime, by how it is written.
///
/// The variants are in the order of time: every moment of one comes before every moment of the
/// next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "every moment is before, within or after the reach of 8 bytes"
)]
pub enum Moment {
    /// Before 8 bytes reach.
    Before(Far),
    /// Nanoseconds since 1970.
    Within(i64),
    /// After 8 bytes reach.
    After(Far),
}

/// A moment that nanoseconds in 8 bytes do not reach: seconds since 1970, and the nanoseconds past
/// them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Far {
    seconds: i64,
    nanos: u32,
}

impl Far {
    /// Seconds since 1970, and the nanoseconds past them.
    #[must_use]
    pub const fn parts(self) -> (i64, u32) {
        (self.seconds, self.nanos)
    }
}

impl Moment {
    /// The moment `nanos` nanoseconds past `seconds` since 1970. None when `nanos` is a second or
    /// more: that is no datetime's.
    #[must_use]
    pub fn of(seconds: i64, nanos: u32) -> Option<Self> {
        if nanos >= NANOS_PER_SECOND {
            return None;
        }
        Some(within(seconds, nanos).map_or_else(
            || {
                let far = Far { seconds, nanos };
                if seconds < 0 {
                    Self::Before(far)
                } else {
                    Self::After(far)
                }
            },
            Self::Within,
        ))
    }

    /// Seconds since 1970, and the nanoseconds past them.
    #[must_use]
    pub const fn parts(self) -> (i64, u32) {
        match self {
            Self::Before(far) | Self::After(far) => far.parts(),
            Self::Within(nanos) => {
                let second = NANOS_PER_SECOND as i64;
                // The remainder is from 0 to a second, so it fits.
                (nanos.div_euclid(second), nanos.rem_euclid(second) as u32)
            }
        }
    }
}

/// The nanoseconds since 1970, where an `i64` holds them. The first second it reaches into starts
/// before it does, so a negative moment is counted back from the second that follows.
fn within(seconds: i64, nanos: u32) -> Option<i64> {
    let second = i64::from(NANOS_PER_SECOND);
    let nanos = i64::from(nanos);
    if seconds < 0 {
        let next = (seconds + 1).checked_mul(second)?;
        next.checked_add(nanos - second)
    } else {
        seconds.checked_mul(second)?.checked_add(nanos)
    }
}

#[cfg(test)]
mod tests {
    use super::Moment;

    const LAST: (i64, u32) = (9_223_372_036, 854_775_807);
    const FIRST: (i64, u32) = (-9_223_372_037, 145_224_192);

    fn of((seconds, nanos): (i64, u32)) -> Moment {
        Moment::of(seconds, nanos).expect("a datetime's nanoseconds")
    }

    #[test]
    fn eight_bytes_reach_to_their_last_nanosecond_either_way() {
        assert_eq!(of(LAST), Moment::Within(i64::MAX));
        assert_eq!(of(FIRST), Moment::Within(i64::MIN));
        assert!(matches!(of((LAST.0, LAST.1 + 1)), Moment::After(_)));
        assert!(matches!(of((FIRST.0, FIRST.1 - 1)), Moment::Before(_)));
        assert!(matches!(of((LAST.0 + 1, 0)), Moment::After(_)));
        assert!(matches!(of((FIRST.0 - 1, 999_999_999)), Moment::Before(_)));
        assert_eq!(of((-1, 999_999_999)), Moment::Within(-1));
        assert_eq!(of((0, 0)), Moment::Within(0));
    }

    #[test]
    fn a_moment_gives_back_its_parts_and_sorts_as_they_do() {
        let ascending = [
            (i64::MIN, 0),
            (i64::MIN, 1),
            (FIRST.0 - 1, 999_999_999),
            (FIRST.0, FIRST.1 - 1),
            FIRST,
            (-2, 999_999_999),
            (-1, 0),
            (-1, 999_999_999),
            (0, 0),
            (0, 1),
            (1, 0),
            LAST,
            (LAST.0, LAST.1 + 1),
            (LAST.0 + 1, 0),
            (i64::MAX, 999_999_999),
        ];
        for pair in ascending.windows(2) {
            assert!(of(pair[0]) < of(pair[1]), "{pair:?}");
        }
        for parts in ascending {
            assert_eq!(of(parts).parts(), parts);
        }
    }

    #[test]
    fn a_whole_second_of_nanoseconds_is_no_datetime_s() {
        assert_eq!(Moment::of(0, 1_000_000_000), None);
        assert_eq!(Moment::of(i64::MAX, u32::MAX), None);
    }
}
