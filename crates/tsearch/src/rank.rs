//! How well a text matches a query: [`rank`] and [`rank_by_covers`].

mod cover;

pub use cover::rank_by_covers;

use crate::matching::{Index, counts};
use crate::query::{Node, Term, TsQuery, Weights};
use crate::vector::{Place, TsVector, Weight};

/// What each [`Weight`] is worth, from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Factors([f32; 4]);

/// A weight is worth more than 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("weight out of range")]
#[non_exhaustive]
pub struct BadWeight;

impl Default for Factors {
    fn default() -> Self {
        Self([0.1, 0.2, 0.4, 1.0])
    }
}

impl Factors {
    /// What `D`, `C`, `B` and `A` are worth, where one below 0 means the usual.
    ///
    /// # Errors
    ///
    /// One is above 1.
    pub fn new(factors: [f32; 4]) -> Result<Self, BadWeight> {
        let Self(mut all) = Self::default();
        for (factor, said) in all.iter_mut().zip(factors) {
            if said >= 0.0 {
                *factor = said;
            }
            if *factor > 1.0 {
                return Err(BadWeight);
            }
        }
        Ok(Self(all))
    }

    const fn of(self, weight: Weight) -> f32 {
        let Self([d, c, b, a]) = self;
        match weight {
            Weight::D => d,
            Weight::C => c,
            Weight::B => b,
            Weight::A => a,
        }
    }
}

/// How the length of a text counts against it, as a sum of what `PostgreSQL` numbers: 1 divides by
/// the logarithm of its length, 2 by its length, 4 by how far apart the covers are, 8 by how many
/// words it has, 16 by the logarithm of that, and 32 makes `rank / (rank + 1)` of what comes out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scaling(i32);

impl Scaling {
    /// The one of that number. What it adds beyond the six means nothing.
    #[must_use]
    pub const fn new(number: i32) -> Self {
        Self(number)
    }

    const fn has(self, number: i32) -> bool {
        self.0 & number != 0
    }
}

const BY_LOG_OF_LENGTH: i32 = 1;
const BY_LENGTH: i32 = 2;
const BY_DISTANCE: i32 = 4;
const BY_WORDS: i32 = 8;
const BY_LOG_OF_WORDS: i32 = 16;
const BELOW_ONE: i32 = 32;

#[expect(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "a rank is rounded to what a REAL holds, step by step as PostgreSQL does"
)]
const fn rounded(number: f64) -> f32 {
    number as f32
}

/// A count, which is below `2^24`.
fn real(count: usize) -> f64 {
    u32::try_from(count).map_or(f64::INFINITY, f64::from)
}

/// How many words a text had, as far as its vector tells, and how many different ones.
struct Size {
    length: usize,
    words: usize,
}

impl Size {
    fn of(vector: &TsVector) -> Self {
        let (mut length, mut words) = (0, 0);
        for lexeme in vector.words() {
            words += 1;
            length += lexeme.places().count().max(1);
        }
        Self { length, words }
    }
}

/// What a word is worth that stands so far from another.
fn nearness(distance: u16) -> f32 {
    if distance > 100 {
        return 1e-30;
    }
    rounded(1.0 / (1.005 + 0.05 * (f64::from(distance) / 1.5 - 2.0).exp()))
}

/// The words of `query`, each once.
fn different(query: &TsQuery) -> Vec<&Term> {
    let mut terms = query.terms();
    // Of two that differ in no more than their weights and reach, PostgreSQL has the last.
    terms.reverse();
    terms.sort_by(|one, other| one.word().cmp(other.word()));
    terms.dedup_by(|one, other| one.word() == other.word());
    terms
}

/// Where a word stood, or that it is not known.
struct Stood {
    places: Vec<Place>,
    is_known: Known,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Known {
    Yes,
    No,
}

impl Stood {
    fn of(places: Vec<Place>) -> Self {
        if !places.is_empty() {
            return Self {
                places,
                is_known: Known::Yes,
            };
        }
        Self {
            places: Place::new(u32::MAX, Weight::D).into_iter().collect(),
            is_known: Known::No,
        }
    }
}

/// The rank of a text by how near the words of the query are to one another.
fn rank_near(factors: Factors, index: &Index<'_>, terms: &[&Term]) -> f32 {
    let mut rank: Option<f32> = None;
    // Of the words that a term means, the last one counts for those that come after.
    let mut before: Vec<Stood> = Vec::new();
    for term in terms {
        let mut last = None;
        for lexeme in index.meant(term) {
            let here = Stood::of(lexeme.places().collect());
            for there in &before {
                for (place, other) in here
                    .places
                    .iter()
                    .flat_map(|place| there.places.iter().map(move |other| (place, other)))
                {
                    let mut distance = place.at().abs_diff(other.at());
                    if distance == 0 {
                        if here.is_known == Known::Yes && there.is_known == Known::Yes {
                            continue;
                        }
                        distance = u16::MAX;
                    }
                    let both = factors.of(place.weight()) * factors.of(other.weight());
                    let worth = rounded(f64::from(both * nearness(distance)).sqrt());
                    rank = Some(rank.map_or(worth, |rank| {
                        rounded(1.0 - (1.0 - f64::from(rank)) * (1.0 - f64::from(worth)))
                    }));
                }
            }
            last = Some(here);
        }
        before.extend(last);
    }
    rank.unwrap_or(1e-20)
}

/// The rank of a text by how often it has the words of the query, where each time counts less.
fn rank_often(factors: Factors, index: &Index<'_>, terms: &[&Term]) -> f32 {
    let mut rank = 0.0_f32;
    for lexeme in terms.iter().flat_map(|term| index.meant(term)) {
        let mut sum = 0.0_f32;
        let mut most = (-1.0_f32, 1.0_f32);
        let mut places: Vec<_> = lexeme.places().map(Place::weight).collect();
        if places.is_empty() {
            places.push(Weight::D);
        }
        for (number, weight) in (1_u16..).zip(places) {
            let worth = factors.of(weight);
            let square = f32::from(number) * f32::from(number);
            sum += worth / square;
            if worth > most.0 {
                most = (worth, square);
            }
        }
        // The sum of 1 / n² is π² / 6.
        let worth = f64::from(most.0 + sum - most.0 / most.1) / 1.644_934_066_85;
        rank = rounded(f64::from(rank) + worth);
    }
    match terms.len() {
        0 => rank,
        count => rank / rounded(real(count)),
    }
}

/// How well the text of `vector` matches `query`, by how often it has its words and how near they
/// are to one another: `ts_rank`. It does not ask whether it matches at all.
#[must_use]
pub fn rank(factors: Factors, vector: &TsVector, query: &TsQuery, scaling: Scaling) -> f32 {
    let Some(node) = query.node() else {
        return 0.0;
    };
    if vector.is_empty() {
        return 0.0;
    }
    let index = Index::new(vector);
    let terms = different(query);
    let is_near = matches!(node, Node::All(_) | Node::Phrase(..)) && terms.len() > 1;
    let mut rank = if is_near {
        rank_near(factors, &index, &terms)
    } else {
        rank_often(factors, &index, &terms)
    };
    let size = Size::of(vector);
    let two = std::f64::consts::LN_2;
    if scaling.has(BY_LOG_OF_LENGTH) {
        rank = rounded(f64::from(rank) / (real(size.length + 1).ln() / two));
    }
    if scaling.has(BY_LENGTH) {
        rank /= rounded(real(size.length));
    }
    if scaling.has(BY_WORDS) {
        rank /= rounded(real(size.words));
    }
    if scaling.has(BY_LOG_OF_WORDS) {
        rank = rounded(f64::from(rank) / (real(size.words + 1).ln() / two));
    }
    if scaling.has(BELOW_ONE) {
        rank /= rank + 1.0;
    }
    rank
}

/// The places of a word that count for one of `weights`.
fn counted(places: impl Iterator<Item = Place>, weights: Weights) -> impl Iterator<Item = Place> {
    places.filter(move |place| counts(*place, weights))
}
