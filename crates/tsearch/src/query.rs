//! [`TsQuery`], which says what words a text must have, and how near one another.

mod bytes;
mod draft;
mod edit;
mod text;
#[cfg(feature = "languages")]
mod web;

pub(crate) use draft::{Draft, Joint};
#[cfg(feature = "languages")]
pub(crate) use text::read;
#[cfg(feature = "languages")]
pub(crate) use web::read_plainly;

use std::sync::Arc;

use crate::vector::Weight;

/// How many operators may be in one another.
pub(crate) const DEEPEST: u32 = 100;

/// A query has too many operators in one another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("tsquery has more than {DEEPEST} operators in one another")]
#[non_exhaustive]
pub struct TooDeep;

/// Some of the four [`Weight`]s.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Weights(u8);

impl Weights {
    /// None of them.
    pub const NONE: Self = Self(0);

    /// A bit for each, that of [`Weight::D`] the lowest.
    pub(crate) const fn bits(self) -> u8 {
        self.0
    }

    /// Those of `bits`, unless there are others.
    pub(crate) fn of_bits(bits: u8) -> Option<Self> {
        (bits < 1 << 4).then_some(Self(bits))
    }

    /// These and `weight`.
    #[must_use]
    pub const fn and(self, weight: Weight) -> Self {
        Self(self.0 | 1 << weight.number())
    }

    /// Whether `weight` is among them.
    #[must_use]
    pub const fn has(self, weight: Weight) -> bool {
        self.0 >> weight.number() & 1 == 1
    }

    /// Whether there are none.
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }
}

impl FromIterator<Weight> for Weights {
    fn from_iter<T: IntoIterator<Item = Weight>>(weights: T) -> Self {
        weights.into_iter().fold(Self::NONE, Self::and)
    }
}

/// How much of a word a [`Term`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a term is written with a `*` or without one"
)]
pub enum Reach {
    /// All of it.
    #[default]
    Whole,
    /// Its beginning: `:*`.
    Prefix,
}

/// A word that a query looks for.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Term {
    word: Box<str>,
    weights: Weights,
    reach: Reach,
}

impl Term {
    pub(crate) fn new(word: &str, weights: Weights, reach: Reach) -> Self {
        Self {
            word: word.into(),
            weights,
            reach,
        }
    }

    /// The word, or its beginning.
    #[must_use]
    pub fn word(&self) -> &str {
        &self.word
    }

    /// What it may count for where it stands: anything, where there is none.
    #[must_use]
    pub const fn weights(&self) -> Weights {
        self.weights
    }

    /// Whether [`word`](Self::word) is all of the word.
    #[must_use]
    pub const fn reach(&self) -> Reach {
        self.reach
    }

    /// Whether it means `word`.
    #[must_use]
    pub fn means(&self, word: &str) -> bool {
        match self.reach {
            Reach::Whole => *self.word == *word,
            Reach::Prefix => word.starts_with(&*self.word),
        }
    }
}

/// Part of a query.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Node {
    Term(Term),
    Not(Box<Node>),
    /// At least two, none of them an `All`.
    All(Vec<Node>),
    /// At least two, none of them an `Any`.
    Any(Vec<Node>),
    /// The first, which is no `Phrase`, and at least one after it, each so many words after the
    /// end of what is before.
    Phrase(Box<Node>, Vec<(u16, Node)>),
}

/// Says which words a text must have, and how near one another. The empty one matches nothing.
///
/// Two sort by how many words and operators they have.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct TsQuery(Option<Arc<Node>>);

/// What a text that matches a query has for certain, by which an index finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a term, both and either are all that an index can look for"
)]
pub enum Needed<'a> {
    /// A word that this means.
    Term(&'a Term),
    /// All of these.
    All(Vec<Needed<'a>>),
    /// One of these.
    Any(Vec<Needed<'a>>),
}

impl Node {
    fn depth(&self) -> u32 {
        match self {
            Self::Term(_) => 0,
            Self::Not(node) => node.depth().saturating_add(1),
            Self::All(nodes) | Self::Any(nodes) => deepest(nodes.iter()),
            Self::Phrase(first, rest) => {
                deepest(std::iter::once(&**first).chain(rest.iter().map(|(_, node)| node)))
            }
        }
    }

    /// How many words and operators it has.
    fn count(&self) -> usize {
        match self {
            Self::Term(_) => 1,
            Self::Not(node) => node.count() + 1,
            Self::All(nodes) | Self::Any(nodes) => {
                nodes.iter().map(|node| node.count() + 1).sum::<usize>() - 1
            }
            Self::Phrase(first, rest) => {
                first.count() + rest.iter().map(|(_, node)| node.count() + 1).sum::<usize>()
            }
        }
    }

    fn terms<'a>(&'a self, terms: &mut Vec<&'a Term>) {
        match self {
            Self::Term(term) => terms.push(term),
            Self::Not(node) => node.terms(terms),
            Self::All(nodes) | Self::Any(nodes) => {
                for node in nodes {
                    node.terms(terms);
                }
            }
            Self::Phrase(first, rest) => {
                first.terms(terms);
                for (_, node) in rest {
                    node.terms(terms);
                }
            }
        }
    }

    fn needed(&self) -> Option<Needed<'_>> {
        match self {
            Self::Term(term) => Some(Needed::Term(term)),
            Self::Not(_) => None,
            Self::All(nodes) => all_needed(nodes.iter()),
            Self::Any(nodes) => nodes
                .iter()
                .map(Self::needed)
                .collect::<Option<_>>()
                .map(Needed::Any),
            Self::Phrase(first, rest) => {
                all_needed(std::iter::once(&**first).chain(rest.iter().map(|(_, node)| node)))
            }
        }
    }

    /// `self & next`.
    pub(crate) fn and(self, next: Self) -> Self {
        let mut nodes = if let Self::All(nodes) = self {
            nodes
        } else {
            vec![self]
        };
        if let Self::All(more) = next {
            nodes.extend(more);
        } else {
            nodes.push(next);
        }
        Self::All(nodes)
    }

    /// `self | next`.
    pub(crate) fn or(self, next: Self) -> Self {
        let mut nodes = if let Self::Any(nodes) = self {
            nodes
        } else {
            vec![self]
        };
        if let Self::Any(more) = next {
            nodes.extend(more);
        } else {
            nodes.push(next);
        }
        Self::Any(nodes)
    }

    /// `self <distance> next`.
    pub(crate) fn then(self, distance: u16, next: Self) -> Self {
        let (first, mut rest) = if let Self::Phrase(first, rest) = self {
            (first, rest)
        } else {
            (Box::new(self), Vec::new())
        };
        rest.push((distance, next));
        Self::Phrase(first, rest)
    }
}

fn deepest<'a>(nodes: impl Iterator<Item = &'a Node>) -> u32 {
    nodes.map(Node::depth).max().unwrap_or(0).saturating_add(1)
}

fn all_needed<'a>(nodes: impl Iterator<Item = &'a Node>) -> Option<Needed<'a>> {
    let mut all: Vec<_> = nodes.filter_map(Node::needed).collect();
    match all.len() {
        0 | 1 => all.pop(),
        _ => Some(Needed::All(all)),
    }
}

impl TsQuery {
    pub(crate) fn of(node: Node) -> Result<Self, TooDeep> {
        if node.depth() > DEEPEST {
            return Err(TooDeep);
        }
        Ok(Self(Some(Arc::new(node))))
    }

    pub(crate) fn node(&self) -> Option<&Node> {
        self.0.as_deref()
    }

    /// Whether it looks for nothing, and so matches nothing.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    /// How many words and operators it has: `numnode`.
    #[must_use]
    pub fn count(&self) -> usize {
        self.node().map_or(0, Node::count)
    }

    /// The words that it looks for or rules out, as often as it names them.
    #[must_use]
    pub fn terms(&self) -> Vec<&Term> {
        let mut terms = Vec::new();
        if let Some(node) = self.node() {
            node.terms(&mut terms);
        }
        terms
    }

    /// What a text that matches it has for certain: nothing, for a query like `!cat`.
    #[must_use]
    pub fn needed(&self) -> Option<Needed<'_>> {
        self.node()?.needed()
    }
}

impl Ord for TsQuery {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.count()
            .cmp(&other.count())
            .then_with(|| self.0.cmp(&other.0))
    }
}

impl PartialOrd for TsQuery {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
