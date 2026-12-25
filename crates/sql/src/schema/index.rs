//! `CREATE INDEX` and `DROP INDEX`.

use leaph_gql::ast::NullOrder;

use super::{OnExisting, OnMissing, Uniqueness};

/// `CREATE [UNIQUE] INDEX [name] ON table (column, …)`.
#[derive(Clone, Debug, PartialEq)]
pub struct CreateIndex {
    pub(crate) name: Option<String>,
    pub(crate) table: String,
    pub(crate) columns: Vec<IndexColumn>,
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

    /// What the index is in the order of, the first column first.
    #[must_use]
    pub fn columns(&self) -> &[IndexColumn] {
        &self.columns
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

/// A column that an index is in the order of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexColumn {
    pub(crate) name: String,
    pub(crate) direction: Direction,
    pub(crate) nulls: Option<NullOrder>,
}

impl IndexColumn {
    /// The column.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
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

/// `DROP INDEX name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropIndex {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
}

impl DropIndex {
    /// The name of the index.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }
}
