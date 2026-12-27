//! What is counted and noticed while a whole statement is lowered.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::shown::Look;
use crate::Source;
use crate::error::{Location, SqlError};

/// The numbers that the subqueries of a statement take, and whose tables it reads.
#[derive(Debug, Default, Clone)]
pub(crate) struct Tally {
    /// The number of the next subquery.
    next: Cell<usize>,
    /// Whose tables have been read, once one has.
    source: Cell<Option<Source>>,
    /// What is known of the only column of each subquery within an expression, by where it is.
    /// Those who count on from here share it.
    looks: Rc<RefCell<BTreeMap<Location, Look>>>,
    /// Where the queries are whose rows are one group because a subquery makes a value of them.
    /// Those who count on from here share it.
    wholes: Rc<RefCell<BTreeSet<Location>>>,
}

impl Tally {
    /// That of a statement which is known to ask `source`, if it is.
    pub(super) fn of(source: Option<Source>) -> Self {
        Self {
            next: Cell::new(0),
            source: Cell::new(source),
            looks: Rc::default(),
            wholes: Rc::default(),
        }
    }

    /// The number of the next subquery.
    pub(super) fn take(&self) -> usize {
        let n = self.next.get();
        self.next.set(n.saturating_add(1));
        n
    }

    /// What is known of the only column of the subquery that is `at`, once that has been looked at.
    pub(super) fn look(&self, at: Location) -> Option<Look> {
        self.looks.borrow().get(&at).cloned()
    }

    /// Notes `look` as that.
    pub(super) fn looked(&self, at: Location, look: Look) {
        let _before = self.looks.borrow_mut().insert(at, look);
    }

    /// Whether a subquery is known to make a value of all rows of the query that is `at`.
    pub(super) fn is_whole(&self, at: Location) -> bool {
        self.wholes.borrow().contains(&at)
    }

    /// Notes that one does.
    pub(super) fn make_whole(&self, at: Location) {
        let _is_new = self.wholes.borrow_mut().insert(at);
    }

    /// Forgets what has been looked at.
    pub(super) fn look_anew(&self) {
        self.looks.borrow_mut().clear();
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
