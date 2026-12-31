//! What is counted and noticed while a whole statement is lowered.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::shown::Look;
use crate::Source;
use crate::catalog::SystemTable;
use crate::error::{Location, SqlError};

/// How many expressions may be lowered for each byte of a statement.
const EACH: usize = 4;

/// How many may be of any statement.
const AT_LEAST: usize = 1 << 16;

/// The numbers that the subqueries of a statement take, and whose tables it reads.
#[derive(Debug, Default, Clone)]
pub(crate) struct Tally {
    /// The number of the next subquery.
    next: Cell<usize>,
    /// Whose tables have been read, once one has.
    source: RefCell<Option<Source>>,
    /// What is known of the only column of each subquery within an expression, by where it is.
    /// Those who count on from here share it.
    looks: Rc<RefCell<BTreeMap<Location, Look>>>,
    /// Where the queries are whose rows are one group because a subquery makes a value of them.
    /// Those who count on from here share it.
    wholes: Rc<RefCell<BTreeSet<Location>>>,
    /// What the statement reads of values that are rows.
    fields: Rc<BTreeSet<String>>,
    /// How many more expressions may be lowered. Those who count on from here share it.
    left: Rc<Cell<usize>>,
}

impl Tally {
    /// That of a statement which is known to ask `source`, if it is, and which reads these `fields`
    /// of values that are rows. Its text is `length` bytes.
    pub(super) fn of(source: Option<Source>, fields: &BTreeSet<String>, length: usize) -> Self {
        Self {
            next: Cell::new(0),
            source: RefCell::new(source),
            looks: Rc::default(),
            wholes: Rc::default(),
            fields: Rc::new(fields.clone()),
            left: Rc::new(Cell::new(
                length.saturating_mul(EACH).saturating_add(AT_LEAST),
            )),
        }
    }

    /// What the statement reads of values that are rows, if it reads any: `*` is all of one.
    pub(super) fn fields(&self) -> Option<Rc<BTreeSet<String>>> {
        (!self.fields.is_empty()).then(|| Rc::clone(&self.fields))
    }

    /// Counts an expression that is lowered `at`.
    ///
    /// What is made of a text is in proportion to it. Some of it is made more than once, as that
    /// by which an aggregate sorts its own values is, and so what is in one such within another is
    /// made time and again.
    pub(super) fn count(&self, at: Location) -> Result<(), SqlError> {
        let left = self.left.get().checked_sub(1);
        self.left.set(left.ok_or(SqlError::TooDeep { at })?);
        Ok(())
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

    /// Notices that a table of the graph is read, and so none of the system's unless its rows are
    /// given.
    pub(super) fn read_own(&self) -> Result<(), SqlError> {
        let mut source = self.source.borrow_mut();
        match *source {
            Some(Source::System) => return Err(SqlError::MixedSources),
            Some(Source::Own | Source::Both(_)) => {}
            None => *source = Some(Source::Own),
        }
        Ok(())
    }

    /// Notices that `table` is read, and says where its rows are.
    pub(super) fn read_system(&self, table: &'static SystemTable) -> Result<Kept, SqlError> {
        let mut source = self.source.borrow_mut();
        match source.get_or_insert(Source::System) {
            Source::Own => Err(SqlError::MixedSources),
            Source::System => Ok(Kept::There),
            Source::Both(given) => {
                if !given.contains(&table) {
                    given.push(table);
                }
                Ok(Kept::Given)
            }
        }
    }

    /// Whose tables were read: its own where there were none.
    pub(super) fn into_source(self) -> Source {
        self.source.into_inner().unwrap_or(Source::Own)
    }
}

/// Where a statement finds the rows of a table of the system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kept {
    /// In the graph of the system, where all that it reads is.
    There,
    /// In the parameter that gives them.
    Given,
}
