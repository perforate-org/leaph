//! Types whose values are labels, in the order that they are declared in.

use leaph_gql::ast::Enumeration;

use super::OnExisting;

/// `CREATE TYPE name AS ENUM ('label', …)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateType {
    pub(crate) of: Enumeration,
}

impl CreateType {
    /// The type: its labels are all different.
    #[must_use]
    pub const fn enumeration(&self) -> &Enumeration {
        &self.of
    }
}

/// `ALTER TYPE name …`, or `CREATE CAST` between it and a text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AlterType {
    pub(crate) name: String,
    pub(crate) change: TypeChange,
}

impl AlterType {
    /// The name of the type.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What becomes of it.
    #[must_use]
    pub const fn change(&self) -> &TypeChange {
        &self.change
    }
}

/// What an `ALTER TYPE` or a `CREATE CAST` makes of an enumerated type.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TypeChange {
    /// `ADD VALUE [IF NOT EXISTS] 'label' [{BEFORE | AFTER} 'other']`
    Add {
        /// The new label.
        label: String,
        /// What to do when there is one.
        existing: OnExisting,
        /// Where it goes.
        place: LabelPlace,
    },
    /// `RENAME VALUE 'label' TO 'other'`: every value that is the one is the other from then on.
    RenameLabel {
        /// What it is called.
        label: String,
        /// What it is to be called.
        to: String,
    },
    /// `RENAME TO name`
    Rename(String),
    /// `SET SCHEMA name`
    Move(String),
    /// `CREATE CAST (text AS name) WITH INOUT`, or the other way: a label is written as a text,
    /// and read from one, wherever the other is asked for. A host that does so anyway has only to
    /// know the type.
    Cast,
}

/// Where a new label goes among those that are there.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LabelPlace {
    /// After all of them.
    Last,
    /// Right before one.
    Before(String),
    /// Right after one.
    After(String),
}
