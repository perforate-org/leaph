//! What is said of what a schema declares, for people to read.

use super::Signature;

/// `COMMENT ON … IS {'text' | NULL}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Comment {
    pub(crate) on: Commented,
    pub(crate) text: Option<String>,
}

impl Comment {
    /// What it is said of.
    #[must_use]
    pub const fn on(&self) -> &Commented {
        &self.on
    }

    /// What is said, in place of what was said before; `None` when nothing is any more. An empty
    /// text is nothing, as in PostgreSQL.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }
}

/// What something may be said of.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Commented {
    /// `TABLE name`
    Table(String),
    /// `COLUMN table.column`
    Column {
        /// The table.
        table: String,
        /// Its column.
        column: String,
    },
    /// `CONSTRAINT name ON table`
    Constraint {
        /// The table.
        table: String,
        /// Its constraint.
        name: String,
    },
    /// `INDEX name`
    Index(String),
    /// `SEQUENCE name`
    Sequence(String),
    /// `VIEW name`
    View(String),
    /// `MATERIALIZED VIEW name`
    MaterializedView(String),
    /// `TYPE name`
    Type(String),
    /// `DOMAIN name`
    Domain(String),
    /// `SCHEMA name`
    Schema(String),
    /// `FUNCTION name [( type, … )]`
    Function(Signature),
}
