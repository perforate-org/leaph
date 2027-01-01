//! [`Vector`]: the `vector` of `pgvector`, floats of 32 bits of which something is near another.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::sync::Arc;

use crate::float::write_real;

/// How many numbers a vector has at most, as in `pgvector`.
pub const MOST_DIMENSIONS: usize = 16_000;

/// How many sums are kept beside one another, for a machine to add several numbers at once. What
/// comes out is the same on all.
const LANES: usize = 8;

/// From 1 to [`MOST_DIMENSIONS`] numbers, each of which is finite. None of them is `-0`.
#[derive(Clone, PartialEq)]
pub struct Vector(Arc<[f32]>);

/// Why some numbers, or a text, are no [`Vector`], or nothing is made of two of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VectorError {
    /// It is not written as one.
    #[error("invalid input syntax for type vector")]
    Malformed,
    /// There are no numbers.
    #[error("vector must have at least 1 dimension")]
    Empty,
    /// There are too many.
    #[error("vector cannot have more than {MOST_DIMENSIONS} dimensions")]
    TooLong,
    /// One of them is none.
    #[error("NaN not allowed in vector")]
    NotANumber,
    /// One of them is infinite.
    #[error("infinite value not allowed in vector")]
    Infinite,
    /// One of them is more than a float of 32 bits has room for.
    #[error("value out of range for type vector")]
    TooGreat,
    /// One of the numbers is NULL.
    #[error("array must not contain nulls")]
    Null,
    /// What is asked of two vectors is only to be had of those with as many numbers.
    #[error("different vector dimensions {0} and {1}")]
    Unequal(usize, usize),
    /// It has another count of numbers than its type says.
    #[error("expected {wanted} dimensions, not {found}")]
    Unexpected {
        /// How many the type says.
        wanted: u64,
        /// How many it has.
        found: usize,
    },
}

/// How far a vector is from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a host has an index for each of them, or says that it has none"
)]
pub enum Distance {
    /// The length of the way between them: `<->`.
    Euclidean,
    /// What their numbers come to multiplied, and negated, so that less is nearer: `<#>`.
    NegativeInner,
    /// 1 less the cosine of the angle between them: `<=>`.
    Cosine,
    /// How far their numbers are apart, added up: `<+>`.
    Taxicab,
}

/// What `each` makes of the numbers of `one` and `other` at the same place, added up.
fn summed(one: &[f32], other: &[f32], each: impl Fn(f64, f64) -> f64) -> f64 {
    let (ones, last) = one.as_chunks::<LANES>();
    let (others, last_others) = other.as_chunks::<LANES>();
    let mut lanes = [0.0_f64; LANES];
    for (chunk, beside) in ones.iter().zip(others) {
        for (lane, (a, b)) in lanes.iter_mut().zip(chunk.iter().zip(beside)) {
            *lane += each(f64::from(*a), f64::from(*b));
        }
    }
    let rest = last.iter().zip(last_others);
    let rest: f64 = rest.map(|(a, b)| each(f64::from(*a), f64::from(*b))).sum();
    lanes.iter().sum::<f64>() + rest
}

impl Distance {
    /// How far `one` is from `other`. It is no number where that is by the angle and one of them
    /// points nowhere.
    ///
    /// # Errors
    ///
    /// [`VectorError::Unequal`] if one of them has more numbers.
    pub fn between(self, one: &Vector, other: &Vector) -> Result<f64, VectorError> {
        let (a, b) = one.beside(other)?;
        let inner = |a, b| summed(a, b, |a, b| a * b);
        Ok(match self {
            Self::Euclidean => summed(a, b, |a, b| (a - b) * (a - b)).sqrt(),
            Self::NegativeInner => -inner(a, b),
            Self::Cosine => {
                let likeness = inner(a, b) / (inner(a, a) * inner(b, b)).sqrt();
                // Rounding may take it past what a cosine is, and NaN stays one.
                1.0 - likeness.clamp(-1.0, 1.0)
            }
            Self::Taxicab => summed(a, b, |a, b| (a - b).abs()),
        })
    }
}

impl Vector {
    /// The one of `numbers`.
    ///
    /// # Errors
    ///
    /// [`VectorError`] if they are none, too many, or not all finite.
    pub fn new(numbers: impl IntoIterator<Item = f32>) -> Result<Self, VectorError> {
        // No more are read than there may be.
        let numbers = numbers.into_iter().take(MOST_DIMENSIONS + 1);
        let numbers = numbers.map(|number| {
            if number.is_nan() {
                Err(VectorError::NotANumber)
            } else if number.is_infinite() {
                Err(VectorError::Infinite)
            } else {
                // `-0` becomes `0`.
                Ok(number + 0.0)
            }
        });
        let numbers: Arc<[f32]> = numbers.collect::<Result<_, _>>()?;
        match numbers.len() {
            0 => Err(VectorError::Empty),
            length if length > MOST_DIMENSIONS => Err(VectorError::TooLong),
            _ => Ok(Self(numbers)),
        }
    }

    /// Its numbers.
    #[must_use]
    pub fn numbers(&self) -> &[f32] {
        &self.0
    }

    /// How many numbers it has.
    #[must_use]
    pub fn dimensions(&self) -> usize {
        self.0.len()
    }

    /// The numbers of both, if they are as many.
    fn beside<'v>(&'v self, other: &'v Self) -> Result<(&'v [f32], &'v [f32]), VectorError> {
        if self.dimensions() == other.dimensions() {
            Ok((&self.0, &other.0))
        } else {
            Err(VectorError::Unequal(self.dimensions(), other.dimensions()))
        }
    }

    /// What `each` makes of the numbers of both at the same place.
    ///
    /// # Errors
    ///
    /// [`VectorError::Unequal`] if one of them has more numbers, and [`VectorError::TooGreat`] if
    /// there is no room for what some of them come to.
    pub fn with(&self, other: &Self, each: impl Fn(f32, f32) -> f32) -> Result<Self, VectorError> {
        let (a, b) = self.beside(other)?;
        let made = Self::new(a.iter().zip(b).map(|(a, b)| each(*a, *b)));
        made.map_err(|_| VectorError::TooGreat)
    }

    /// How long the way is that it goes.
    #[must_use]
    pub fn norm(&self) -> f64 {
        summed(&self.0, &self.0, |a, b| a * b).sqrt()
    }

    /// The one of length 1 that points the same way; itself if it points nowhere.
    #[must_use]
    #[expect(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        reason = "a number between -1 and 1 is rounded to one of 32 bits"
    )]
    pub fn normalized(&self) -> Self {
        let norm = self.norm();
        if norm == 0.0 {
            return self.clone();
        }
        let numbers = self
            .0
            .iter()
            .map(|number| (f64::from(*number) / norm) as f32 + 0.0);
        Self(numbers.collect())
    }

    /// Its numbers, and then those of `next`.
    ///
    /// # Errors
    ///
    /// [`VectorError::TooLong`] if they are too many.
    pub fn followed_by(&self, next: &Self) -> Result<Self, VectorError> {
        Self::new(self.0.iter().chain(next.0.iter()).copied())
    }

    /// `count` of its numbers from the one at `start` on, where the first is at 1. What lies
    /// outside is left out.
    ///
    /// # Errors
    ///
    /// [`VectorError::Empty`] if none is left.
    pub fn part(&self, start: i32, count: i32) -> Result<Self, VectorError> {
        let end = i64::from(start).saturating_add(i64::from(count.max(0)));
        let places = 1_i64..;
        let some = self.0.iter().zip(places);
        let some = some.filter(|(_, place)| (i64::from(start)..end).contains(place));
        Self::new(some.map(|(number, _)| *number))
    }

    /// Its numbers as bytes, the lowest byte of each first.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .collect()
    }

    /// The one that `bytes` are.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let (numbers, rest) = bytes.as_chunks::<4>();
        let numbers = numbers.iter().map(|number| f32::from_le_bytes(*number));
        rest.is_empty().then(|| Self::new(numbers).ok()).flatten()
    }
}

/// Vectors added up, in more digits than they have.
#[derive(Clone, Debug, PartialEq)]
pub struct VectorSum(Vec<f64>);

impl VectorSum {
    /// That of `times` times `first` alone.
    #[must_use]
    pub fn of(first: &Vector, times: f64) -> Self {
        Self(first.0.iter().map(|one| f64::from(*one) * times).collect())
    }

    /// Adds `more`.
    ///
    /// # Errors
    ///
    /// [`VectorError::Unequal`] if it has another count of numbers.
    pub fn add(&mut self, more: &Self) -> Result<(), VectorError> {
        if self.0.len() != more.0.len() {
            return Err(VectorError::Unequal(self.0.len(), more.0.len()));
        }
        for (sum, more) in self.0.iter_mut().zip(&more.0) {
            *sum += more;
        }
        Ok(())
    }

    /// It divided by `count`.
    ///
    /// # Errors
    ///
    /// [`VectorError::TooGreat`] if there is no room for what some of the numbers come to.
    pub fn over(&self, count: f64) -> Result<Vector, VectorError> {
        #[expect(
            clippy::as_conversions,
            clippy::cast_possible_truncation,
            reason = "it is rounded, and refused where it becomes infinite"
        )]
        let numbers = self.0.iter().map(|sum| (sum / count) as f32);
        Vector::new(numbers).map_err(|_| VectorError::TooGreat)
    }
}

impl Eq for Vector {}

impl PartialOrd for Vector {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// By the first number that differs, and by how many there are where none does.
impl Ord for Vector {
    fn cmp(&self, other: &Self) -> Ordering {
        let both = self.0.iter().zip(other.0.iter());
        let mut orders = both.map(|(a, b)| a.total_cmp(b));
        let first = orders.find(|order| order.is_ne());
        first.unwrap_or_else(|| self.dimensions().cmp(&other.dimensions()))
    }
}

impl fmt::Display for Vector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, number) in self.0.iter().enumerate() {
            f.write_str(if place == 0 { "[" } else { "," })?;
            f.write_str(&write_real(*number))?;
        }
        f.write_str("]")
    }
}

impl fmt::Debug for Vector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Vector({self})")
    }
}

/// The number that `text` is.
fn number(text: &str) -> Result<f32, VectorError> {
    let text = text.trim_matches(is_space);
    let number: f32 = text.parse().map_err(|_| VectorError::Malformed)?;
    if number.is_infinite() && text.contains(|letter: char| letter.is_ascii_digit()) {
        return Err(VectorError::TooGreat);
    }
    Ok(number)
}

/// Whether `letter` may stand between the numbers.
const fn is_space(letter: char) -> bool {
    matches!(letter, ' ' | '\t' | '\n' | '\r' | '\u{b}' | '\u{c}')
}

impl FromStr for Vector {
    type Err = VectorError;

    /// Numbers between `[` and `]`, with commas between them.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let text = text.trim_matches(is_space);
        let inner = text
            .strip_prefix('[')
            .and_then(|text| text.strip_suffix(']'));
        let inner = inner.ok_or(VectorError::Malformed)?;
        if inner.trim_matches(is_space).is_empty() {
            return Err(VectorError::Empty);
        }
        // Each of a text that is too long is not kept.
        let numbers = inner.split(',').take(MOST_DIMENSIONS + 1).map(number);
        Self::new(numbers.collect::<Result<Vec<_>, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::{Distance, MOST_DIMENSIONS, Vector, VectorError};

    fn vector(text: &str) -> Vector {
        text.parse().unwrap()
    }

    #[test]
    fn a_vector_is_written_as_pgvector_writes_it() {
        for (text, wanted) in [
            ("[1,2,3]", "[1,2,3]"),
            (" [ 1.50 ,\t-2, .5e1 ] ", "[1.5,-2,5]"),
            (
                "[1e6,123456.7,0.0001,0.00001,-0]",
                "[1e+06,123456.7,0.0001,1e-05,0]",
            ),
            ("[3.4028235e38]", "[3.4028235e+38]"),
        ] {
            let read = vector(text);
            assert_eq!(read.to_string(), wanted);
            assert_eq!(vector(wanted), read);
            assert_eq!(Vector::from_bytes(&read.to_bytes()), Some(read));
        }
    }

    #[test]
    fn what_is_no_vector_is_refused() {
        for (text, why) in [
            ("", VectorError::Malformed),
            ("1,2", VectorError::Malformed),
            ("[1,2", VectorError::Malformed),
            ("[1,,2]", VectorError::Malformed),
            ("[1,]", VectorError::Malformed),
            ("[a]", VectorError::Malformed),
            ("[ ]", VectorError::Empty),
            ("[NaN]", VectorError::NotANumber),
            ("[1,Infinity]", VectorError::Infinite),
            ("[4e38]", VectorError::TooGreat),
        ] {
            assert_eq!(text.parse::<Vector>(), Err(why), "{text}");
        }
        let many = |count| Vector::new(std::iter::repeat_n(1.0, count));
        assert_eq!(many(MOST_DIMENSIONS).unwrap().dimensions(), MOST_DIMENSIONS);
        assert_eq!(many(MOST_DIMENSIONS + 1), Err(VectorError::TooLong));
        let text = format!("[{}1]", "1,".repeat(MOST_DIMENSIONS));
        assert_eq!(text.parse::<Vector>(), Err(VectorError::TooLong));
        assert_eq!(Vector::from_bytes(&[0; 5]), None);
        assert_eq!(Vector::from_bytes(&f32::NAN.to_le_bytes()), None);
    }

    #[test]
    fn distances_are_those_of_pgvector() {
        // Ten numbers, so that some are added beside one another and some are not.
        let one = vector("[1,2,3,4,5,6,7,8,9,10]");
        let other = vector("[10,9,8,7,6,5,4,3,2,1]");
        for (distance, wanted) in [
            (Distance::Euclidean, 330_f64.sqrt()),
            (Distance::NegativeInner, -220.0),
            (Distance::Cosine, 1.0 - 220.0 / 385.0),
            (Distance::Taxicab, 50.0),
        ] {
            let told = distance.between(&one, &other).unwrap();
            assert!((told - wanted).abs() < 1e-12, "{distance:?}: {told}");
            let short = distance.between(&one, &vector("[1,2]")).unwrap_err();
            assert_eq!(short.to_string(), "different vector dimensions 10 and 2");
        }
        let angle = |one, other| {
            Distance::Cosine
                .between(&vector(one), &vector(other))
                .unwrap()
        };
        assert!(angle("[1,1]", "[3e38,3e38]").abs() < f64::EPSILON);
        assert!(angle("[1,0]", "[0,0]").is_nan());
    }

    #[test]
    fn vectors_are_made_of_others() {
        let (one, other) = (vector("[1,2,3]"), vector("[4,5,-3]"));
        assert_eq!(one.with(&other, |a, b| a + b), Ok(vector("[5,7,0]")));
        let great = vector("[3e38]");
        assert_eq!(great.with(&great, |a, b| a + b), Err(VectorError::TooGreat));
        assert!(one.with(&great, |a, b| a + b).is_err());
        assert_eq!(one.followed_by(&great), Ok(vector("[1,2,3,3e38]")));
        assert_eq!(vector("[3,4]").normalized(), vector("[0.6,0.8]"));
        assert_eq!(vector("[0,0]").normalized(), vector("[0,0]"));
        assert!((vector("[3,4]").norm() - 5.0).abs() < f64::EPSILON);
    }

    #[test]
    fn a_part_has_only_what_there_is() {
        let whole = vector("[1,2,3,4,5]");
        for (start, count, wanted) in [
            (1, 3, Some("[1,2,3]")),
            (3, 2, Some("[3,4]")),
            (-1, 3, Some("[1]")),
            (3, 9, Some("[3,4,5]")),
            (i32::MAX, i32::MAX, None),
            (1, 0, None),
            (3, -1, None),
            (-9, 5, None),
        ] {
            let part = whole.part(start, count);
            assert_eq!(part.ok(), wanted.map(vector), "{start}, {count}");
        }
    }

    #[test]
    fn vectors_have_an_order() {
        let mut all = ["[2]", "[1,5]", "[1]", "[1,-5,9]", "[-1,7]"].map(vector);
        all.sort();
        assert_eq!(
            all,
            ["[-1,7]", "[1]", "[1,-5,9]", "[1,5]", "[2]"].map(vector)
        );
    }
}
