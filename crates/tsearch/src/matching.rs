//! How a [`TsQuery`] matches a text: `@@`.

use std::cmp::Ordering;

use crate::query::{Node, Reach, Term, TsQuery, Weights};
use crate::vector::{Lexeme, Place, TsVector};

/// Whether something is so, where what is known may not tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Verdict {
    No,
    /// It would be, if the words were near enough, which is not known.
    Perhaps,
    Yes,
}

/// Where a part of a query matches a text.
#[derive(Clone, Debug)]
pub(crate) enum Found {
    Nowhere,
    /// Somewhere, but it is not known where.
    Somewhere,
    /// So that it ends at these places.
    At(Spots),
    /// So that it ends at any other than these.
    Except(Spots),
}

/// Places in a text, from the first to the last, each the end of so many words and one more.
#[derive(Clone, Debug, Default)]
pub(crate) struct Spots {
    ends: Vec<u32>,
    width: u32,
}

impl Spots {
    /// The places of one word, the first first.
    pub(crate) fn of(places: impl IntoIterator<Item = Place>) -> Self {
        Self {
            ends: places
                .into_iter()
                .map(|place| u32::from(place.at()))
                .collect(),
            width: 0,
        }
    }

    #[cfg(feature = "languages")]
    pub(crate) fn ends(&self) -> &[u32] {
        &self.ends
    }

    #[cfg(feature = "languages")]
    /// How many words before its last one a match begins.
    pub(crate) const fn width(&self) -> u32 {
        self.width
    }
}

/// Which of two lists of places has one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    First,
    Both,
    Second,
}

/// Two lists of places, each to be moved on by so much before they are compared.
struct Aligned<'a> {
    first: (&'a [u32], u32),
    second: (&'a [u32], u32),
    width: u32,
}

impl<'a> Aligned<'a> {
    /// Both as far on as if they were equally wide.
    fn wide(first: &'a Spots, second: &'a Spots) -> Self {
        let width = first.width.max(second.width);
        Self {
            first: (&first.ends, width - first.width),
            second: (&second.ends, width - second.width),
            width,
        }
    }

    /// The second so many words after the first.
    fn apart(first: &'a Spots, second: &'a Spots, distance: u16) -> Self {
        let distance = u32::from(distance) + second.width;
        Self {
            first: (&first.ends, distance),
            second: (&second.ends, 0),
            width: distance + first.width,
        }
    }
}

/// The places that `sides` of the two lists have.
fn merged(lists: &Aligned<'_>, sides: &[Side]) -> Spots {
    let on = |(places, by): (&[u32], u32)| -> Vec<u32> {
        places
            .iter()
            .map(|place| place.saturating_add(by))
            .collect()
    };
    let (first, second) = (on(lists.first), on(lists.second));
    let mut first = first.into_iter().peekable();
    let mut second = second.into_iter().peekable();
    let mut ends = Vec::new();
    loop {
        let side = match (first.peek(), second.peek()) {
            (Some(one), Some(other)) => match one.cmp(other) {
                Ordering::Less => Side::First,
                Ordering::Equal => Side::Both,
                Ordering::Greater => Side::Second,
            },
            (Some(_), None) => Side::First,
            (None, Some(_)) => Side::Second,
            (None, None) => break,
        };
        let place = match side {
            Side::First => first.next(),
            Side::Second => second.next(),
            Side::Both => first.next().and(second.next()),
        };
        if sides.contains(&side) {
            ends.extend(place);
        }
    }
    Spots {
        ends,
        width: lists.width,
    }
}

impl Found {
    /// At `spots`, or nowhere if there are none.
    fn at(spots: Spots) -> Self {
        if spots.ends.is_empty() {
            Self::Nowhere
        } else {
            Self::At(spots)
        }
    }

    const fn verdict(&self) -> Verdict {
        match self {
            Self::Nowhere => Verdict::No,
            Self::Somewhere => Verdict::Perhaps,
            Self::At(_) | Self::Except(_) => Verdict::Yes,
        }
    }

    fn negated(self) -> Self {
        match self {
            Self::Nowhere => Self::Except(Spots::default()),
            Self::Somewhere => Self::Somewhere,
            Self::At(spots) => Self::Except(spots),
            Self::Except(spots) => Self::at(spots),
        }
    }

    /// Where both match, `align`ed.
    fn and(&self, other: &Self, align: impl Fn(&Spots, &Spots, &[Side]) -> Spots) -> Self {
        match (self, other) {
            (Self::Nowhere, _) | (_, Self::Nowhere) => Self::Nowhere,
            (Self::Somewhere, _) | (_, Self::Somewhere) => Self::Somewhere,
            (Self::At(one), Self::At(two)) => Self::at(align(one, two, &[Side::Both])),
            (Self::At(one), Self::Except(two)) => Self::at(align(one, two, &[Side::First])),
            (Self::Except(one), Self::At(two)) => Self::at(align(one, two, &[Side::Second])),
            (Self::Except(one), Self::Except(two)) => {
                Self::Except(align(one, two, &[Side::First, Side::Both, Side::Second]))
            }
        }
    }

    /// Where either matches.
    fn or(self, other: Self) -> Self {
        let align =
            |one: &Spots, two: &Spots, sides: &[Side]| merged(&Aligned::wide(one, two), sides);
        match (self, other) {
            (Self::Nowhere, one) | (one, Self::Nowhere) => one,
            (Self::Somewhere, _) | (_, Self::Somewhere) => Self::Somewhere,
            (Self::At(one), Self::At(two)) => {
                Self::at(align(&one, &two, &[Side::First, Side::Both, Side::Second]))
            }
            (Self::At(one), Self::Except(two)) => Self::Except(align(&one, &two, &[Side::Second])),
            (Self::Except(one), Self::At(two)) => Self::Except(align(&one, &two, &[Side::First])),
            (Self::Except(one), Self::Except(two)) => {
                Self::Except(align(&one, &two, &[Side::Both]))
            }
        }
    }
}

/// What is known of the words of a text.
pub(crate) trait Text {
    /// Whether it has the word of `term`.
    fn has(&self, term: &Term) -> bool;

    /// Where.
    fn find(&self, term: &Term) -> Found;
}

/// How `node` matches `text`, wherever it does.
pub(crate) fn verdict(node: &Node, text: &impl Text) -> Verdict {
    match node {
        Node::Term(term) if text.has(term) => Verdict::Yes,
        Node::Term(_) => Verdict::No,
        Node::Not(node) => match verdict(node, text) {
            Verdict::No => Verdict::Yes,
            Verdict::Perhaps => Verdict::Perhaps,
            Verdict::Yes => Verdict::No,
        },
        Node::All(nodes) => {
            let mut all = Verdict::Yes;
            for node in nodes {
                all = all.min(verdict(node, text));
                if all == Verdict::No {
                    break;
                }
            }
            all
        }
        Node::Any(nodes) => {
            let mut any = Verdict::No;
            for node in nodes {
                any = any.max(verdict(node, text));
                if any == Verdict::Yes {
                    break;
                }
            }
            any
        }
        // Words of which it is not known where they stood are not near one another.
        Node::Phrase(..) => {
            let known = found(node, text).verdict();
            if known == Verdict::Perhaps {
                Verdict::No
            } else {
                known
            }
        }
    }
}

/// Where `node` matches `text`.
pub(crate) fn found(node: &Node, text: &impl Text) -> Found {
    match node {
        Node::Term(term) => text.find(term),
        Node::Not(node) => found(node, text).negated(),
        Node::All(nodes) => {
            let mut nodes = nodes.iter();
            let first = nodes
                .next()
                .map_or(Found::Nowhere, |node| found(node, text));
            nodes.fold(first, |all, node| {
                all.and(&found(node, text), |one, two, sides| {
                    merged(&Aligned::wide(one, two), sides)
                })
            })
        }
        Node::Any(nodes) => nodes
            .iter()
            .fold(Found::Nowhere, |any, node| any.or(found(node, text))),
        Node::Phrase(first, rest) => {
            rest.iter()
                .fold(found(first, text), |before, (distance, node)| {
                    before.and(&found(node, text), |one, two, sides| {
                        merged(&Aligned::apart(one, two, *distance), sides)
                    })
                })
        }
    }
}

/// The words of a vector, so that one is found among them.
pub(crate) struct Index<'a>(Vec<Lexeme<'a>>);

impl<'a> Index<'a> {
    pub(crate) fn new(vector: &'a TsVector) -> Self {
        Self(vector.words().collect())
    }

    /// The words that `term` means.
    pub(crate) fn meant(&self, term: &Term) -> &[Lexeme<'a>] {
        let from = self.0.partition_point(|lexeme| lexeme.word() < term.word());
        let rest = self.0.get(from..).unwrap_or(&[]);
        let count = match term.reach() {
            Reach::Whole => {
                usize::from(rest.first().is_some_and(|lexeme| term.means(lexeme.word())))
            }
            Reach::Prefix => rest.partition_point(|lexeme| term.means(lexeme.word())),
        };
        rest.get(..count).unwrap_or(&[])
    }
}

/// Whether a place counts for one of `weights`: any does, where there are none.
pub(crate) const fn counts(place: Place, weights: Weights) -> bool {
    weights.is_none() || weights.has(place.weight())
}

impl Text for Index<'_> {
    fn has(&self, term: &Term) -> bool {
        self.meant(term).iter().any(|lexeme| {
            // As in PostgreSQL, a word without places counts for every weight.
            term.weights().is_none()
                || lexeme.places().is_none()
                || lexeme.places().any(|place| counts(place, term.weights()))
        })
    }

    fn find(&self, term: &Term) -> Found {
        let mut ends = Vec::new();
        let meant = self.meant(term);
        for lexeme in meant {
            if lexeme.places().is_none() {
                return Found::Somewhere;
            }
            let places = lexeme
                .places()
                .filter(|place| counts(*place, term.weights()));
            ends.extend(places.map(|place| u32::from(place.at())));
        }
        if meant.len() > 1 {
            ends.sort_unstable();
            ends.dedup();
        }
        Found::at(Spots { ends, width: 0 })
    }
}

impl TsVector {
    /// Whether the text has the words that `query` says, as near one another as it says: `@@`.
    #[must_use]
    pub fn matches(&self, query: &TsQuery) -> bool {
        query
            .node()
            .is_some_and(|node| verdict(node, &Index::new(self)) != Verdict::No)
    }
}
