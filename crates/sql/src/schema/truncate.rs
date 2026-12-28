//! Tables that lose all of their rows at once.

use super::Dependents;

/// `TRUNCATE [TABLE] name, … [RESTART IDENTITY | CONTINUE IDENTITY] [CASCADE | RESTRICT]`: all of
/// them are empty afterwards, or none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Truncate {
    pub(crate) tables: Vec<String>,
    pub(crate) numbers: Numbering,
    pub(crate) dependents: Dependents,
}

impl Truncate {
    /// The labels of the tables, at least one, each as often as it was given.
    #[must_use]
    pub fn tables(&self) -> &[String] {
        &self.tables
    }

    /// What becomes of the sequences that belong to their columns.
    #[must_use]
    pub const fn numbers(&self) -> Numbering {
        self.numbers
    }

    /// What to do about a table that has rows refer to one of them and is not among them: with
    /// [`Dependents::Drop`] it is emptied too.
    #[must_use]
    pub const fn dependents(&self) -> Dependents {
        self.dependents
    }
}

/// What a [`Truncate`] does to the sequences of the columns of its tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Numbering {
    /// They go on as they were (`CONTINUE IDENTITY`, the default).
    Continue,
    /// They start again (`RESTART IDENTITY`).
    Restart,
}
