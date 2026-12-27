//! Types whose values are labels, in the order that they are declared in.

use leaph_gql::ast::Enumeration;

use super::{Dependents, OnExisting, OnMissing};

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

/// `ALTER TYPE name …`.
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

/// What an `ALTER TYPE` makes of an enumerated type.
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

/// `DROP TYPE name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropType {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropType {
    /// The name of the type.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when columns are of it.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}
