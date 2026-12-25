//! The order of documents, which is that of `PostgreSQL`'s `jsonb`: `null`, strings, numbers,
//! truth values, arrays, objects. Of two arrays or objects the one with more in it is the
//! greater.

use std::cmp::Ordering;

use super::{Json, JsonRef, Node};

impl Node<'_> {
    const fn rank(&self) -> u8 {
        match self {
            Self::Null => 0,
            Self::Text(_) => 1,
            Self::Number(_) => 2,
            Self::Bool(_) => 3,
            Self::Array(_) => 4,
            Self::Object(_) => 5,
        }
    }
}

impl Ord for JsonRef<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.node(), other.node()) {
            (Node::Text(one), Node::Text(other)) => one.cmp(other),
            (Node::Number(one), Node::Number(other)) => one.cmp(&other),
            (Node::Bool(one), Node::Bool(other)) => one.cmp(&other),
            (Node::Array(one), Node::Array(other)) => {
                let count = one.clone().count().cmp(&other.clone().count());
                count.then_with(|| one.cmp(other))
            }
            (Node::Object(one), Node::Object(other)) => {
                let count = one.clone().count().cmp(&other.clone().count());
                count.then_with(|| one.cmp(other))
            }
            (one, other) => one.rank().cmp(&other.rank()),
        }
    }
}

impl PartialOrd for JsonRef<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Json {
    fn cmp(&self, other: &Self) -> Ordering {
        self.root().cmp(&other.root())
    }
}

impl PartialOrd for Json {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
