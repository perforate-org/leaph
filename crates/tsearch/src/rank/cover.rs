//! The rank of a text by its covers: stretches of it, as short as they can be, that match.

use std::collections::VecDeque;

use super::{
    BELOW_ONE, BY_DISTANCE, BY_LENGTH, BY_LOG_OF_LENGTH, BY_LOG_OF_WORDS, BY_WORDS, Factors,
    Scaling, Size, counted, real, rounded,
};
use crate::matching::{Found, Index, Spots, Text, Verdict, verdict};
use crate::query::{Node, Term, TsQuery};
use crate::vector::{Place, TsVector};

/// A word of a text that a query names.
struct Word {
    place: Place,
    /// Which of the terms mean it.
    terms: Vec<usize>,
}

/// The words of a query, each once, and where a stretch of a text has them.
struct Stretch<'a> {
    terms: &'a [&'a Term],
    places: Vec<VecDeque<Place>>,
}

/// From which end a [`Stretch`] grows.
#[derive(Clone, Copy)]
enum End {
    Front,
    Back,
}

impl<'a> Stretch<'a> {
    fn new(terms: &'a [&'a Term]) -> Self {
        Self {
            terms,
            places: terms.iter().map(|_| VecDeque::new()).collect(),
        }
    }

    fn add(&mut self, word: &Word, end: End) {
        for term in &word.terms {
            let Some(places) = self.places.get_mut(*term) else {
                continue;
            };
            let last = match end {
                End::Front => places.front(),
                End::Back => places.back(),
            };
            if last.is_some_and(|last| last.at() == word.place.at()) {
                continue;
            }
            match end {
                End::Front => places.push_front(word.place),
                End::Back => places.push_back(word.place),
            }
        }
    }

    fn places(&self, term: &Term) -> Option<&VecDeque<Place>> {
        let number = self.terms.binary_search(&term).ok()?;
        self.places.get(number).filter(|places| !places.is_empty())
    }
}

impl Text for Stretch<'_> {
    fn has(&self, term: &Term) -> bool {
        self.places(term).is_some()
    }

    fn find(&self, term: &Term) -> Found {
        self.places(term).map_or(Found::Nowhere, |places| {
            Found::At(Spots::of(places.iter().copied()))
        })
    }
}

/// The words of the text that the terms mean, from the first to the last.
fn words_of(vector: &TsVector, terms: &[&Term]) -> Vec<Word> {
    let index = Index::new(vector);
    let mut all = Vec::new();
    for (number, term) in terms.iter().enumerate() {
        for lexeme in index.meant(term) {
            let places = counted(lexeme.places(), term.weights());
            all.extend(places.map(|place| (place, lexeme.word(), number)));
        }
    }
    all.sort_unstable();
    let mut words: Vec<(Word, &str)> = Vec::new();
    for (place, text, term) in all {
        match words.last_mut() {
            Some((word, before)) if word.place == place && *before == text => word.terms.push(term),
            _ => words.push((
                Word {
                    place,
                    terms: vec![term],
                },
                text,
            )),
        }
    }
    words.into_iter().map(|(word, _)| word).collect()
}

/// The first cover of `words` from `from` on: the numbers of its first and its last word, and
/// where to look for the next.
fn cover(
    words: &[Word],
    node: &Node,
    terms: &[&Term],
    mut from: usize,
) -> Option<(usize, usize, usize)> {
    loop {
        let mut stretch = Stretch::new(terms);
        let mut ahead = words.iter().enumerate().skip(from);
        let last = ahead.find_map(|(number, word)| {
            stretch.add(word, End::Back);
            (verdict(node, &stretch) != Verdict::No).then_some(number)
        })?;
        let mut stretch = Stretch::new(terms);
        let mut back = words.iter().enumerate().take(last + 1).skip(from).rev();
        let first = back.find_map(|(number, word)| {
            stretch.add(word, End::Front);
            (verdict(node, &stretch) != Verdict::No).then_some(number)
        });
        // Backwards, a query that rules words out may match nothing.
        if let Some(first) = first {
            return Some((first, last, first + 1));
        }
        from += 1;
    }
}

/// How well the text of `vector` matches `query`, by how short its stretches are that match, and
/// how many: `ts_rank_cd`. A vector without places has none.
#[must_use]
pub fn rank_by_covers(
    factors: Factors,
    vector: &TsVector,
    query: &TsQuery,
    scaling: Scaling,
) -> f32 {
    let Some(node) = query.node() else {
        return 0.0;
    };
    let mut terms = query.terms();
    terms.sort_unstable();
    terms.dedup();
    let words = words_of(vector, &terms);
    let mut rank = 0.0_f64;
    let mut gaps = 0.0_f64;
    let mut covers = 0_u32;
    let mut before = 0.0_f64;
    let mut from = 0;
    while let Some((first, last, next)) = cover(&words, node, &terms, from) {
        from = next;
        let Some(inside) = words.get(first..=last) else {
            break;
        };
        let (Some(begin), Some(end)) = (inside.first(), inside.last()) else {
            break;
        };
        let light: f64 = inside
            .iter()
            .map(|word| 1.0 / f64::from(factors.of(word.place.weight())))
            .sum();
        let (begin, end) = (begin.place.at(), end.place.at());
        let others = inside.len() - 1;
        // Where places are no longer told apart, half of the words are taken for others.
        let noise = usize::from(end.saturating_sub(begin))
            .checked_sub(others)
            .unwrap_or(others >> 1);
        rank += real(inside.len()) / light / real(1 + noise);
        let middle = f64::from(u32::from(begin) + u32::from(end)) / 2.0;
        if covers > 0 && middle > before {
            gaps += 1.0 / (middle - before);
        }
        before = middle;
        covers += 1;
    }
    if words.is_empty() {
        return 0.0;
    }
    let size = Size::of(vector);
    if scaling.has(BY_LOG_OF_LENGTH) {
        rank /= real(size.length + 1).ln();
    }
    if scaling.has(BY_LENGTH) {
        rank /= real(size.length);
    }
    if scaling.has(BY_DISTANCE) && covers > 0 && gaps > 0.0 {
        rank /= f64::from(covers) / gaps;
    }
    if scaling.has(BY_WORDS) {
        rank /= real(size.words);
    }
    if scaling.has(BY_LOG_OF_WORDS) {
        rank /= real(size.words + 1).ln() / std::f64::consts::LN_2;
    }
    if scaling.has(BELOW_ONE) {
        rank /= rank + 1.0;
    }
    rounded(rank)
}
