//! `CREATE INDEX` and `DROP INDEX`.

use leaph_gql::ast::NullOrder;
use leaph_gql::value::vector::Distance;

use super::{Formula, OnExisting, Uniqueness};

/// `CREATE [UNIQUE] INDEX [name] ON table [USING method] ({column | (expr)}, …)
/// [INCLUDE (column, …)] [WHERE condition]`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    pub(crate) name: Option<String>,
    pub(crate) table: String,
    pub(crate) method: Method,
    pub(crate) columns: Vec<IndexColumn>,
    pub(crate) included: Vec<String>,
    pub(crate) condition: Option<Formula>,
    pub(crate) uniqueness: Uniqueness,
    pub(crate) existing: OnExisting,
}

impl CreateIndex {
    /// The name, unless the host is to give one.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// The label of the rows in the index.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// How it finds rows.
    #[must_use]
    pub const fn method(&self) -> Method {
        self.method
    }

    /// What the index is in the order of, the first column first; or the one whose words it has.
    #[must_use]
    pub fn columns(&self) -> &[IndexColumn] {
        &self.columns
    }

    /// The columns that it keeps beside those. No row is found by what they say alone. An index of
    /// words tells by them which rows a condition of theirs is met by; one in an order only saves
    /// reads by them, so that a host may leave them out of it.
    #[must_use]
    pub fn included(&self) -> &[String] {
        &self.included
    }

    /// The condition on the rows in the index, if it has not all of the table's: one for which it is
    /// not true is not there, and may have what another has.
    #[must_use]
    pub const fn condition(&self) -> Option<&Formula> {
        self.condition.as_ref()
    }

    /// Whether two rows may have the same in all of the columns.
    #[must_use]
    pub const fn uniqueness(&self) -> Uniqueness {
        self.uniqueness
    }

    /// What to do when there is an index of that name.
    #[must_use]
    pub const fn existing(&self) -> OnExisting {
        self.existing
    }
}

/// How an index finds rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Method {
    /// By the order of its columns (`btree` or `hash`, the default).
    #[default]
    Ordered,
    /// By the words in its one column (`bm25`).
    Words,
    /// By what is in the arrays and documents of its columns (`gin`): by any entry or value there,
    /// or by several at once.
    Contents,
    /// By how near the vector in its one column is to another (`hnsw` or `ivfflat`).
    Nearest(Distance),
}

/// What of a document an index of [`Method::Contents`] has. Of an array it has the entries, whichever
/// this is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Contents {
    /// Its values, and its keys by themselves, by which `?` finds it (`jsonb_ops`, the default).
    #[default]
    Keyed,
    /// Its values alone, each where it is (`jsonb_path_ops`).
    Valued,
}

/// What an index is in the order of.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum IndexKey {
    /// A column.
    Column(String),
    /// What the columns of a row come to.
    Computed(Formula),
}

/// A column of an index, and how its values go.
#[derive(Clone, Debug, PartialEq)]
pub struct IndexColumn {
    pub(crate) key: IndexKey,
    pub(crate) direction: Direction,
    pub(crate) nulls: Option<NullOrder>,
    pub(crate) contents: Contents,
}

impl IndexColumn {
    /// What it has of each row.
    #[must_use]
    pub const fn key(&self) -> &IndexKey {
        &self.key
    }

    /// Which way its values go.
    #[must_use]
    pub const fn direction(&self) -> Direction {
        self.direction
    }

    /// Where the rows without one are, if the statement says.
    #[must_use]
    pub const fn nulls(&self) -> Option<NullOrder> {
        self.nulls
    }

    /// What of each document an index of [`Method::Contents`] has.
    #[must_use]
    pub const fn contents(&self) -> Contents {
        self.contents
    }
}

/// Which way the values of a column go in an index.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Direction {
    /// The least first (`ASC`, the default).
    #[default]
    Ascending,
    /// The greatest first (`DESC`).
    Descending,
}
