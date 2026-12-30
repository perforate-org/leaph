//! What makes one [`TsQuery`] of others.

use super::{Node, TooDeep, TsQuery};
use crate::scan::Malformed;

/// How far apart two words may be at most.
pub(super) const FARTHEST: u16 = 16_384;

/// What two queries are together, where one that is empty says nothing.
fn joined(
    one: &TsQuery,
    other: &TsQuery,
    join: impl FnOnce(Node, Node) -> Node,
) -> Result<TsQuery, TooDeep> {
    match (one.node(), other.node()) {
        (None, _) => Ok(other.clone()),
        (_, None) => Ok(one.clone()),
        (Some(one), Some(other)) => TsQuery::of(join(one.clone(), other.clone())),
    }
}

impl TsQuery {
    /// What matches both: `&&`.
    ///
    /// # Errors
    ///
    /// It has too many operators in one another.
    pub fn and(&self, other: &Self) -> Result<Self, TooDeep> {
        joined(self, other, Node::and)
    }

    /// What matches either: `||`.
    ///
    /// # Errors
    ///
    /// It has too many operators in one another.
    pub fn or(&self, other: &Self) -> Result<Self, TooDeep> {
        joined(self, other, Node::or)
    }

    /// What does not match it: `!!`.
    ///
    /// # Errors
    ///
    /// It has too many operators in one another.
    pub fn negated(&self) -> Result<Self, TooDeep> {
        self.node().map_or_else(
            || Ok(Self::default()),
            |node| Self::of(Node::Not(Box::new(node.clone()))),
        )
    }

    /// What matches it, and `next` so many words later: `tsquery_phrase`.
    ///
    /// # Errors
    ///
    /// The distance is above 16,384, or it has too many operators in one another.
    pub fn then(&self, distance: i32, next: &Self) -> Result<Self, Malformed> {
        let distance = u16::try_from(distance)
            .ok()
            .filter(|distance| *distance <= FARTHEST)
            .ok_or(Malformed::Distance)?;
        Ok(joined(self, next, |one, other| one.then(distance, other))?)
    }

    /// Whether it names every word that `other` does: `@>`.
    #[must_use]
    pub fn names_all_of(&self, other: &Self) -> bool {
        let ours = self.terms();
        let mut theirs = other.terms().into_iter();
        theirs.all(|term| ours.iter().any(|one| one.word == term.word))
    }

    /// What is left without what it rules out, as a text: `querytree`. `T`, where nothing is.
    #[must_use]
    pub fn needed_text(&self) -> String {
        match self.node().map(|node| node.clone().affirmed()) {
            None => String::new(),
            Some(None) => "T".to_owned(),
            Some(Some(node)) => node.to_string(),
        }
    }
}

impl Node {
    fn affirmed(self) -> Option<Self> {
        match self {
            Self::Term(_) => Some(self),
            Self::Not(_) => None,
            Self::All(nodes) => nodes
                .into_iter()
                .filter_map(Self::affirmed)
                .reduce(Self::and),
            Self::Any(nodes) => {
                let nodes: Option<Vec<_>> = nodes.into_iter().map(Self::affirmed).collect();
                nodes?.into_iter().reduce(Self::or)
            }
            Self::Phrase(first, rest) => {
                rest.into_iter()
                    .fold(first.affirmed(), |left, (distance, next)| {
                        match (left, next.affirmed()) {
                            (Some(one), Some(other)) => Some(one.then(distance, other)),
                            (one, other) => one.or(other),
                        }
                    })
            }
        }
    }
}
