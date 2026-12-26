//! What is counted and noticed while a whole statement is lowered.

use std::cell::Cell;

use crate::Source;
use crate::error::SqlError;

/// The numbers that the subqueries of a statement take, and whose tables it reads.
#[derive(Debug, Default, Clone)]
pub(crate) struct Tally {
    /// The number of the next subquery.
    next: Cell<usize>,
    /// Whose tables have been read, once one has.
    source: Cell<Option<Source>>,
}

impl Tally {
    /// That of a statement which is known to ask `source`, if it is.
    pub(super) const fn of(source: Option<Source>) -> Self {
        Self {
            next: Cell::new(0),
            source: Cell::new(source),
        }
    }

    /// The number of the next subquery.
    pub(super) fn take(&self) -> usize {
        let n = self.next.get();
        self.next.set(n.saturating_add(1));
        n
    }

    /// Notices that a table of `source` is read, of which no other than its like is.
    pub(super) fn read(&self, source: Source) -> Result<(), SqlError> {
        if self.source.get().is_some_and(|before| before != source) {
            return Err(SqlError::MixedSources);
        }
        self.source.set(Some(source));
        Ok(())
    }

    /// Whose tables were read: its own where there were none.
    pub(super) fn source(&self) -> Source {
        self.source.get().unwrap_or(Source::Own)
    }
}
