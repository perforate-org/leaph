//! What a statement changes, and what it says of tables for one connection only.

use super::super::ast::{Aside, Change, InsertRows, Statement, Whole};
use super::Parser;
use crate::aims::{Fed, OnCommit};
use crate::error::{Construct, SqlError};
use crate::views::Naming;

impl Parser<'_> {
    /// `[GLOBAL | LOCAL] {TEMPORARY | TEMP}`, before what is made for the connection only.
    ///
    /// An `UNLOGGED` table may lose its rows in a crash; it need not, so it is like any other.
    pub(super) fn is_passing(&mut self) -> bool {
        if self.is_word(0, "unlogged") && self.is_word(1, "table") {
            self.bump();
            return false;
        }
        let is_said = |parser: &Self, ahead| {
            parser.is_word(ahead, "temporary") || parser.is_word(ahead, "temp")
        };
        let reach = self.is_any(&["global", "local"]) && is_said(self, 1);
        if reach {
            self.bump();
        }
        let is_passing = is_said(self, 0);
        if is_passing {
            self.bump();
            self.aims.temporary = Some(OnCommit::default());
        }
        is_passing
    }

    /// Whose the table is that the statement makes.
    pub(super) const fn made_for(&self) -> Naming {
        match self.aims.temporary {
            Some(_) => Naming::Temporary,
            None => Naming::New,
        }
    }

    /// Whether `ON COMMIT` comes next.
    pub(super) fn at_commit(&self) -> bool {
        self.is_word(0, "on") && self.is_word(1, "commit")
    }

    /// `[ON COMMIT {PRESERVE ROWS | DELETE ROWS | DROP}]`, of a table for the connection only.
    pub(super) fn on_commit(&mut self) -> Result<(), SqlError> {
        if !self.at_commit() {
            return Ok(());
        }
        if self.aims.temporary.is_none() {
            return Err(self.unsupported(Construct::Clause));
        }
        self.bump();
        self.bump();
        let then = if self.eat("drop") {
            OnCommit::Drop
        } else {
            let then = if self.eat("delete") {
                OnCommit::Delete
            } else {
                self.expect("preserve")?;
                OnCommit::Preserve
            };
            self.expect("rows")?;
            then
        };
        self.aims.temporary = Some(then);
        Ok(())
    }

    /// The `INSERT` that `whole` is, which began at the token `first`, taken apart: `None` when it
    /// is none, or its rows are no query by themselves.
    pub(super) fn fed(&self, whole: &Whole, first: usize) -> Option<Fed> {
        let Statement::Change(change) = &whole.statement else {
            return None;
        };
        let Change::Insert(insert) = &**change else {
            return None;
        };
        let is_query = match &insert.rows {
            InsertRows::Values(rows) => {
                let mut rows = rows.iter();
                rows.all(|row| !row.is_empty() && row.iter().all(Option::is_some))
            }
            InsertRows::Query(_) | InsertRows::Each(..) => true,
        };
        if !is_query || whole.asides.iter().any(Aside::changes) {
            return None;
        }
        let [begins, rows, after] = self.added?;
        let said = |from: usize, to: usize| {
            let last = to.checked_sub(1).filter(|last| *last >= from);
            let Some(last) = last else {
                return Some("");
            };
            let text = self.tokens.get(from)?.start..self.tokens.get(last)?.end;
            self.sql.get(text)
        };
        Some(Fed {
            query: [said(first, begins)?, said(rows, after)?].join(" "),
            before: said(begins, rows)?.to_owned(),
            after: said(after, self.next)?.to_owned(),
        })
    }
}
