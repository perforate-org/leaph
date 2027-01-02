//! What a statement does to which tables, for a host that has some of them for one connection only.

use std::collections::BTreeSet;

use crate::schema::TriggerEvent;

/// What becomes of the rows of a table for one connection only at the end of a transaction.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(clippy::exhaustive_enums, reason = "a host must tell every one apart")]
pub enum OnCommit {
    /// They stay (the default).
    #[default]
    Preserve,
    /// They are deleted.
    Delete,
    /// The table is dropped.
    Drop,
}

/// What a statement changes, before anything is known of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aims {
    /// What it changes the rows or the schema of, or makes, and the tables that it holds that
    /// against.
    pub(crate) names: BTreeSet<String>,
    /// That it makes a table for one connection only, if it does.
    pub(crate) temporary: Option<OnCommit>,
    /// The rows that it adds, if it is an `INSERT` of those of a query.
    pub(crate) fed: Option<Fed>,
}

impl Aims {
    /// The names of the tables that it changes, and of all of the host that a change to the schema
    /// names, as [`Mentions::tables`](crate::Mentions::tables) says them.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.names.iter().map(String::as_str)
    }

    /// What becomes of the table that it makes at the end of a transaction, if it makes one with
    /// `TEMPORARY`.
    #[must_use]
    pub const fn temporary(&self) -> Option<OnCommit> {
        self.temporary
    }

    /// The query that an `INSERT` adds the rows of, if it is one that a host may ask by itself.
    #[must_use]
    pub const fn fed(&self) -> Option<&Fed> {
        self.fed.as_ref()
    }
}

/// What a statement does to a table, be there rows that it does that to or none.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Doing {
    pub(crate) event: TriggerEvent,
    pub(crate) table: String,
    pub(crate) columns: Vec<String>,
}

impl Doing {
    /// What it does.
    #[must_use]
    pub const fn event(&self) -> TriggerEvent {
        self.event
    }

    /// The table that it does that to.
    #[must_use]
    pub fn table(&self) -> &str {
        &self.table
    }

    /// The columns that an `UPDATE` sets.
    #[must_use]
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
}

/// An `INSERT` of the rows of a query, taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fed {
    pub(crate) query: String,
    pub(crate) before: String,
    pub(crate) after: String,
}

impl Fed {
    /// The query, with what the `WITH` before the `INSERT` names.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The `INSERT` of the rows of `query` in its place.
    #[must_use]
    pub fn by(&self, query: &str) -> String {
        [&self.before, query, &self.after].join(" ")
    }
}
