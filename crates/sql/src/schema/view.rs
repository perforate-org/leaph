//! Queries that are read by a name.

use super::Filling;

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

/// `REFRESH MATERIALIZED VIEW [CONCURRENTLY] name [WITH [NO] DATA]`: have the rows that are kept be
/// those that the query has now.
///
/// Whether it says `CONCURRENTLY` is nothing to a host, which has others read the rows of before
/// until those of now are there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefreshView {
    pub(crate) name: String,
    /// The name as the statement writes it.
    pub(crate) written: String,
    pub(crate) rows: Filling,
}

impl RefreshView {
    /// The name of the view.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The same as the statement writes it, for the host to write others.
    #[must_use]
    pub fn written(&self) -> &str {
        &self.written
    }

    /// The rows that it is to have.
    #[must_use]
    pub const fn rows(&self) -> Filling {
        self.rows
    }
}
