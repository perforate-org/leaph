//! Statements about indexes and uniqueness constraints, of which standard GQL has none.

use crate::Value;
use crate::token::Span;
use crate::types::EdgeDirection;

/// A statement that makes or drops an index or a uniqueness constraint.
///
/// It is no part of a [`GqlProgram`](super::GqlProgram): `parser::parse_index_statements` reads
/// texts of nothing else.
#[derive(Clone, Debug, PartialEq)]
#[expect(clippy::exhaustive_enums, reason = "one comes and one goes")]
pub enum IndexStatement {
    /// `CREATE [TEXT] INDEX <name> [IF NOT EXISTS] FOR <pattern> ON (…)`,
    /// `CREATE VECTOR INDEX <name> [IF NOT EXISTS] FOR (v:Label) ON (v.property)
    /// [WITH [v.property, …]] [OPTIONS {name: literal, …}]` or
    /// `CREATE CONSTRAINT <name> [IF NOT EXISTS] FOR (v:Label) REQUIRE v.property IS UNIQUE`.
    Create(CreateIndex),
    /// `DROP [TEXT | VECTOR] INDEX <name> [IF EXISTS]` or `DROP CONSTRAINT <name> [IF EXISTS]`.
    Drop(DropIndex),
}

/// What a statement calls the thing it makes or drops.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(clippy::exhaustive_enums, reason = "the grammar has no other")]
pub enum IndexKind {
    /// `INDEX`: it finds elements by a property.
    Index,
    /// `TEXT INDEX`: it finds nodes by the words in a property.
    Text,
    /// `VECTOR INDEX`: it finds nodes by how near a property is to something.
    Vector,
    /// `CONSTRAINT`: no two elements have the same value of a property.
    Unique,
}

/// See [`IndexStatement::Create`].
#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    /// The statement.
    pub span: Span,
    /// Which index it is, or that it is a constraint.
    pub kind: IndexKind,
    /// What it is to be called.
    pub name: String,
    /// `IF NOT EXISTS` was given: one of this name is no error.
    pub if_not_exists: bool,
    /// Which elements it is of.
    pub elements: IndexedElements,
    /// Their property: a path of names, one unless it lies in a record.
    pub property: Vec<String>,
    /// `WITH [n.property, …]`: what a text or a vector index keeps of each node besides, each a path
    /// like [`Self::property`].
    pub beside: Vec<Vec<String>>,
    /// `OPTIONS {name: literal, …}` of a vector index, in the order given.
    pub options: Vec<(String, Value)>,
}

/// See [`IndexStatement::Drop`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropIndex {
    /// The statement.
    pub span: Span,
    /// Which index it is, or that it is a constraint.
    pub kind: IndexKind,
    /// What it is called.
    pub name: String,
    /// `IF EXISTS` was given: that there is none is no error.
    pub if_exists: bool,
}

/// The elements that an index is of. A text index, a vector index or a constraint is of
/// nodes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::exhaustive_enums,
    reason = "a host is to say of each whether it has such indexes"
)]
pub enum IndexedElements {
    /// `FOR (n:Label) ON (n.property)`.
    Nodes {
        /// The label they carry.
        label: String,
    },
    /// `FOR ()-[e:Label]->() ON (e.property)`, in any of the seven directions.
    Edges {
        /// The label they carry.
        label: String,
        /// How the pattern writes them.
        direction: EdgeDirection,
    },
    /// `FOR (u)-[e:Label]->() ON (u, e.property)`: the edges that leave each node, by themselves; or
    /// `FOR (u)<-[e:Label]-()`, those that come to it.
    EdgesOfNode {
        /// The label they carry.
        label: String,
        /// How the pattern writes them, the node first: to the right or to the left.
        direction: EdgeDirection,
    },
}
