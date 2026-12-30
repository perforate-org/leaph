//! A query as it is said, where some of the words are such that no text is found by them.

use super::{Node, Reach, Term, TooDeep, TsQuery, Weights};

/// A query that is being read.
#[derive(Debug)]
pub(crate) enum Draft {
    /// A word that no text is found by, like "the".
    #[cfg_attr(
        not(feature = "languages"),
        expect(dead_code, reason = "it takes a language to know such a word")
    )]
    Stop,
    Term(Term),
    Not(Box<Draft>),
    /// The first, and what follows it, joined from the left.
    Joined(Box<Draft>, Vec<(Joint, Draft)>),
}

/// What is between two parts of a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Joint {
    And,
    Or,
    /// The second is so many words after the first.
    Then(u16),
}

/// What is left of a [`Draft`] without its [`Stop`](Draft::Stop)s, and how much farther what
/// stands before and after it is than it says.
struct Left {
    node: Option<Node>,
    before: u16,
    after: u16,
}

impl Left {
    const fn as_said(node: Option<Node>) -> Self {
        Self {
            node,
            before: 0,
            after: 0,
        }
    }

    /// Where nothing is left, `before` and `after` are the same, and one of them counts.
    fn joined(self, joint: Joint, next: Self) -> Self {
        let Joint::Then(distance) = joint else {
            return self.joined_loosely(joint, next);
        };
        match (self.node, next.node) {
            (None, None) => {
                let gap = add(add(self.before, distance), next.before);
                Self {
                    node: None,
                    before: gap,
                    after: gap,
                }
            }
            (None, Some(node)) => Self {
                node: Some(node),
                before: add(add(self.before, distance), next.before),
                after: next.after,
            },
            (Some(node), None) => Self {
                node: Some(node),
                before: self.before,
                after: add(add(self.after, distance), next.after),
            },
            (Some(one), Some(other)) => Self {
                node: Some(one.then(add(add(distance, self.after), next.before), other)),
                before: self.before,
                after: next.after,
            },
        }
    }

    fn joined_loosely(self, joint: Joint, next: Self) -> Self {
        match (self.node, next.node) {
            (None, None) => {
                let gap = self.before.max(next.before);
                Self {
                    node: None,
                    before: gap,
                    after: gap,
                }
            }
            (None, node @ Some(_)) => Self { node, ..next },
            (node @ Some(_), None) => Self { node, ..self },
            (Some(one), Some(other)) => Self::as_said(Some(if joint == Joint::And {
                one.and(other)
            } else {
                one.or(other)
            })),
        }
    }
}

/// How far two words are apart that are so far from one between them. No text tells two distances
/// apart that are both longer than it may be.
fn add(one: u16, other: u16) -> u16 {
    one.saturating_add(other)
}

impl Draft {
    pub(crate) const fn term(word: Box<str>, weights: Weights, reach: Reach) -> Self {
        Self::Term(Term {
            word,
            weights,
            reach,
        })
    }

    /// `first`, and `rest` joined to it from the left.
    pub(crate) fn joined(first: Self, rest: Vec<(Joint, Self)>) -> Self {
        if rest.is_empty() {
            return first;
        }
        Self::Joined(Box::new(first), rest)
    }

    fn left(self) -> Left {
        match self {
            Self::Stop => Left::as_said(None),
            Self::Term(term) => Left::as_said(Some(Node::Term(term))),
            Self::Not(draft) => {
                let left = draft.left();
                Left {
                    node: left.node.map(|node| Node::Not(Box::new(node))),
                    ..left
                }
            }
            Self::Joined(first, rest) => {
                rest.into_iter().fold(first.left(), |left, (joint, next)| {
                    left.joined(joint, next.left())
                })
            }
        }
    }

    /// The query that is left of it.
    pub(crate) fn finish(self) -> Result<TsQuery, TooDeep> {
        self.left()
            .node
            .map_or_else(|| Ok(TsQuery::default()), TsQuery::of)
    }
}
