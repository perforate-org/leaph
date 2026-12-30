//! [`TsVector`], a text as the words that it is found by.

mod edit;
mod text;

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use crate::bytes::{Reader, write_number, write_text};

/// The last place that is told from others; what stands after it stands there too.
const LAST: u16 = 16_383;
/// How many bytes a word has at most.
pub(crate) const LONGEST: usize = 2047;
/// How many places of one word are kept.
const MOST_PLACES: usize = 256;
/// How many bytes the words and their places take at most, as `PostgreSQL` lays them out.
const MOST_BYTES: usize = 1_048_575;

/// How much a word counts where it stands: a title more than a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "the four letters that PostgreSQL has"
)]
pub enum Weight {
    /// The least, and what is not said.
    #[default]
    D,
    /// More than [`D`](Self::D).
    C,
    /// More than [`C`](Self::C).
    B,
    /// The most.
    A,
}

impl Weight {
    /// All of them, the least first.
    pub const ALL: [Self; 4] = [Self::D, Self::C, Self::B, Self::A];

    /// The weight that `letter` names, of either case.
    #[must_use]
    pub const fn of(letter: char) -> Option<Self> {
        match letter {
            'a' | 'A' => Some(Self::A),
            'b' | 'B' => Some(Self::B),
            'c' | 'C' => Some(Self::C),
            'd' | 'D' => Some(Self::D),
            _ => None,
        }
    }

    /// Its number, the least 0.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::D => 0,
            Self::C => 1,
            Self::B => 2,
            Self::A => 3,
        }
    }

    /// The weight of that number.
    #[must_use]
    pub const fn numbered(number: u8) -> Option<Self> {
        match number {
            0 => Some(Self::D),
            1 => Some(Self::C),
            2 => Some(Self::B),
            3 => Some(Self::A),
            _ => None,
        }
    }

    /// Its letter.
    #[must_use]
    pub const fn letter(self) -> char {
        match self {
            Self::D => 'D',
            Self::C => 'C',
            Self::B => 'B',
            Self::A => 'A',
        }
    }
}

/// Where a word stood in a text, the first word at 1, and how much it counts there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Place {
    at: u16,
    weight: Weight,
}

impl Place {
    /// The place after `at - 1` others, unless `at` is 0. Those past the 16,383rd are one.
    #[must_use]
    pub fn new(at: u32, weight: Weight) -> Option<Self> {
        let at = u16::try_from(at).map_or(LAST, |at| at.min(LAST));
        (at > 0).then_some(Self { at, weight })
    }

    /// How many words came before it, and one.
    #[must_use]
    pub const fn at(self) -> u16 {
        self.at
    }

    /// How much the word counts there.
    #[must_use]
    pub const fn weight(self) -> Weight {
        self.weight
    }
}

/// The words are too many or too long for one vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TooLong {
    /// One word is.
    #[error("word is too long ({0} bytes, max {LONGEST} bytes)")]
    Word(usize),
    /// All together are.
    #[error("string is too long for tsvector ({0} bytes, max {MOST_BYTES} bytes)")]
    Words(usize),
}

/// A text as the words that it is found by, in the order of their bytes, and where each stood.
///
/// It is kept as one run of bytes, which takes about half of what `PostgreSQL` needs, and which is
/// the same for equal vectors.
///
/// Two sort as they do in `PostgreSQL`: by what they take there, then by how many words they have.
/// That order means nothing, but it is one.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct TsVector(Arc<[u8]>);

/// The words of a [`TsVector`], in the order of their bytes.
#[derive(Clone, Debug)]
pub struct Words<'a>(Reader<'a>);

/// A word of a [`TsVector`].
#[derive(Clone, Copy, Debug)]
pub struct Lexeme<'a> {
    word: &'a str,
    count: u32,
    bytes: Reader<'a>,
}

/// Where a word stood: each place once, the first first. None, where that was not kept.
#[derive(Clone, Debug)]
pub struct Places<'a> {
    left: u32,
    last: u32,
    bytes: Reader<'a>,
}

impl<'a> Lexeme<'a> {
    /// The word.
    #[must_use]
    pub const fn word(self) -> &'a str {
        self.word
    }

    /// Where it stood.
    #[must_use]
    pub const fn places(self) -> Places<'a> {
        Places {
            left: self.count,
            last: 0,
            bytes: self.bytes,
        }
    }
}

impl Places<'_> {
    /// How many there are.
    #[must_use]
    pub const fn count_left(&self) -> u32 {
        self.left
    }

    /// Whether there is none.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        self.left == 0
    }
}

impl Iterator for Places<'_> {
    type Item = Place;

    fn next(&mut self) -> Option<Place> {
        self.left = self.left.checked_sub(1)?;
        let number = self.bytes.number()?;
        let weight = if number & 1 == 0 {
            Weight::D
        } else {
            Weight::numbered(self.bytes.byte()?)?
        };
        self.last = self.last.checked_add(number >> 1)?;
        let at = u16::try_from(self.last).ok()?;
        Some(Place { at, weight })
    }
}

impl<'a> Iterator for Words<'a> {
    type Item = Lexeme<'a>;

    fn next(&mut self) -> Option<Lexeme<'a>> {
        let word = self.0.text()?;
        let count = self.0.number()?;
        let lexeme = Lexeme {
            word,
            count,
            bytes: self.0,
        };
        let mut places = lexeme.places();
        while places.next().is_some() {}
        self.0 = places.bytes;
        Some(lexeme)
    }
}

/// A [`TsVector`] as it is written, word after word in their order.
#[derive(Debug, Default)]
struct Writer {
    bytes: Vec<u8>,
    /// What `PostgreSQL` would need for the words and places.
    taken: usize,
}

impl Writer {
    fn write(&mut self, word: &str, places: impl ExactSizeIterator<Item = Place>) {
        write_text(&mut self.bytes, word);
        let count = places.len();
        write_number(&mut self.bytes, u32::try_from(count).unwrap_or(u32::MAX));
        self.taken = taken(self.taken, word, count);
        let mut last = 0;
        for place in places {
            let step = u32::from(place.at.saturating_sub(last)) << 1;
            last = place.at;
            if place.weight == Weight::D {
                write_number(&mut self.bytes, step);
            } else {
                write_number(&mut self.bytes, step | 1);
                self.bytes.push(place.weight.number());
            }
        }
    }

    fn finish(self) -> Result<TsVector, TooLong> {
        if self.taken > MOST_BYTES {
            return Err(TooLong::Words(self.taken));
        }
        Ok(TsVector(self.bytes.into()))
    }
}

/// What `PostgreSQL` has written after `before` bytes and `word` with its places: those begin at an
/// even byte, after how many they are, two bytes each.
const fn taken(before: usize, word: &str, places: usize) -> usize {
    let after = before.saturating_add(word.len());
    if places == 0 {
        return after;
    }
    after
        .next_multiple_of(2)
        .saturating_add(2)
        .saturating_add(places.saturating_mul(2))
}

impl Default for TsVector {
    fn default() -> Self {
        Self(Arc::new([]))
    }
}

impl TsVector {
    /// The vector of `words`, each with where it stood, in any order: a word that comes twice stood
    /// in the places of both.
    ///
    /// # Errors
    ///
    /// They are too many, or one is too long.
    pub fn collect(
        words: impl IntoIterator<Item = (Box<str>, Vec<Place>)>,
    ) -> Result<Self, TooLong> {
        Self::collect_most(words, MOST_PLACES)
    }

    /// [`collect`](Self::collect), with so many places of each word at most.
    pub(crate) fn collect_most(
        words: impl IntoIterator<Item = (Box<str>, Vec<Place>)>,
        most: usize,
    ) -> Result<Self, TooLong> {
        let mut words: Vec<_> = words.into_iter().collect();
        if let Some((word, _)) = words.iter().find(|(word, _)| word.len() > LONGEST) {
            return Err(TooLong::Word(word.len()));
        }
        words.sort_by(|(one, _), (other, _)| one.cmp(other));
        words.dedup_by(|(word, places), (kept, all)| {
            let is_same = word == kept;
            if is_same {
                all.append(places);
            }
            is_same
        });
        let mut writer = Writer::default();
        for (word, mut places) in words {
            places.sort_by_key(|place| place.at);
            let is_long = places.first().is_some_and(|place| place.at < LAST);
            places.dedup_by(|place, kept| {
                let is_same = place.at == kept.at;
                // Of one place, the heaviest stays: but of those too far on to be told apart, the
                // one that came first.
                if is_same && !(is_long && place.at == LAST) {
                    kept.weight = kept.weight.max(place.weight);
                }
                is_same
            });
            places.truncate(most);
            writer.write(&word, places.into_iter());
        }
        writer.finish()
    }

    /// Its words.
    #[must_use]
    pub fn words(&self) -> Words<'_> {
        Words(Reader::new(&self.0))
    }

    /// How many words it has.
    #[must_use]
    pub fn len(&self) -> usize {
        self.words().count()
    }

    /// Whether it has no word.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The bytes that it is kept as.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// The vector that [`as_bytes`](Self::as_bytes) wrote, or none where `bytes` are not such.
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let mut reader = Reader::new(bytes);
        let mut last: Option<&str> = None;
        while !reader.is_done() {
            let word = reader.text()?;
            if word.is_empty() || word.len() > LONGEST || last.is_some_and(|last| last >= word) {
                return None;
            }
            last = Some(word);
            let mut at = 0;
            let count = reader.number()?;
            if usize::try_from(count).ok()? > MOST_PLACES {
                return None;
            }
            for _ in 0..count {
                let number = reader.number()?;
                if number & 1 == 1 {
                    let weight = Weight::numbered(reader.byte()?)?;
                    if weight == Weight::D {
                        return None;
                    }
                }
                let step = number >> 1;
                at += step;
                if step == 0 || at > u32::from(LAST) {
                    return None;
                }
            }
        }
        Some(Self(bytes.into()))
    }

    /// What it takes in `PostgreSQL`, but for what every vector takes, and how many words it has.
    fn taken(&self) -> (usize, usize) {
        let (mut bytes, mut words) = (0, 0);
        for lexeme in self.words() {
            let places = usize::try_from(lexeme.places().left).unwrap_or(usize::MAX);
            bytes = taken(bytes, lexeme.word, places);
            words += 1;
        }
        (words * 4 + bytes, words)
    }
}

/// The order of two words that stand at the same number of their vectors.
fn compare(one: Lexeme<'_>, other: Lexeme<'_>) -> Ordering {
    // One without places comes after one with them, and otherwise the more, the later and the
    // heavier come first.
    one.places()
        .is_none()
        .cmp(&other.places().is_none())
        .then_with(|| one.word.cmp(other.word))
        .then_with(|| other.places().left.cmp(&one.places().left))
        .then_with(|| other.places().cmp(one.places()))
}

impl Ord for TsVector {
    fn cmp(&self, other: &Self) -> Ordering {
        self.taken().cmp(&other.taken()).then_with(|| {
            let mut pairs = self.words().zip(other.words());
            pairs
                .find_map(|(one, other)| Some(compare(one, other)).filter(|order| order.is_ne()))
                .unwrap_or(Ordering::Equal)
        })
    }
}

impl PartialOrd for TsVector {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Debug for TsVector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TsVector({self})")
    }
}
