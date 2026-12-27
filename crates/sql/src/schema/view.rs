//! Queries that are read by a name.

use super::{Dependents, OnMissing};

/// `CREATE [OR REPLACE] VIEW name [(column, …)] AS query`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateView {
    pub(crate) name: String,
    pub(crate) columns: Vec<String>,
    pub(crate) query: String,
    pub(crate) there: OnView,
}

impl CreateView {
    /// The name of the view.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What the first of its columns are called, when it says so.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }

    /// The query whose rows it has, as it is written: [`crate::Parsed::of`] reads it.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// What to do when there is one of that name.
    #[must_use]
    pub const fn there(&self) -> OnView {
        self.there
    }
}

/// What a `CREATE VIEW` does when there is one of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum OnView {
    /// Refuse the statement.
    Refuse,
    /// Have it be this one from now on (`OR REPLACE`).
    Replace,
}

/// `DROP VIEW name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DropView {
    pub(crate) name: String,
    pub(crate) missing: OnMissing,
    pub(crate) dependents: Dependents,
}

impl DropView {
    /// The name of the view.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What to do when there is none of that name.
    #[must_use]
    pub const fn missing(&self) -> OnMissing {
        self.missing
    }

    /// What to do when other views read it.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}
