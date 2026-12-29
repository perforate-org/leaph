//! Tables that are made of the rows of a query: `CREATE TABLE … AS` and `SELECT … INTO`.

use super::super::ast::{Statement, Whole};
use super::super::lexer::{self, Kind, Symbol};
use super::Parser;
use crate::error::{Construct, Location, SqlError};
use crate::schema::{FillTable, Filling, OnExisting};

/// The words that begin the second operand of a query.
const OPERATORS: &[&str] = &["union", "intersect", "except"];

/// `INTO [TABLE] name` in a query.
pub(super) struct Into {
    /// The index of its first token.
    first: usize,
    /// That of the first token after it.
    after: usize,
    /// What the host calls the table.
    name: String,
    /// What the statement does.
    written: String,
    at: Location,
}

impl Parser<'_> {
    /// Whether what comes next, after the name of a table, makes it of a query: `AS`, or the names
    /// of columns that say no types.
    pub(super) fn at_filling(&self) -> bool {
        self.is_word(0, "as")
            || (self.is_symbol(Symbol::Open)
                && matches!(self.kind(1), Kind::Word(_) | Kind::Quoted(_))
                && matches!(self.kind(2), Kind::Symbol(Symbol::Comma | Symbol::Close)))
    }

    /// `[(column, …)] AS query [WITH [NO] DATA]`, after `CREATE TABLE` and the `name` that is
    /// `written`.
    pub(super) fn filled(
        &mut self,
        (name, written, at): (String, String, Location),
        existing: OnExisting,
    ) -> Result<Statement, SqlError> {
        let columns = self.column_names()?;
        self.expect("as")?;
        let first = self.next;
        // It is read for what is wrong with it: the host reads it again.
        let _query = self.query()?;
        self.is_of_data(at)?;
        let query = self.written_since(first).unwrap_or_default().to_owned();
        let rows = if self.eat("with") {
            let is_empty = self.eat("no");
            self.expect("data")?;
            if is_empty {
                Filling::Nothing
            } else {
                Filling::Queried
            }
        } else {
            Filling::Queried
        };
        Ok(Statement::FillTable(FillTable {
            name,
            written,
            existing,
            columns: columns.into_iter().map(|column| column.folded).collect(),
            query,
            rows,
            at,
        }))
    }

    /// Refuses a query for a table that does something with the connection, which only a host that
    /// holds one sees to before a statement.
    fn is_of_data(&self, at: Location) -> Result<(), SqlError> {
        let is_quiet = self.setters.is_empty() && self.locks.is_empty() && self.recalls.is_empty();
        if is_quiet {
            Ok(())
        } else {
            Err(SqlError::unsupported(Construct::Function, at))
        }
    }

    /// `[INTO [TABLE] name]`, after what a `SELECT` gives.
    pub(super) fn into(&mut self) -> Result<(), SqlError> {
        let (at, first) = (self.at(), self.next);
        if !self.eat("into") {
            return Ok(());
        }
        let _said = self.eat("table");
        let start = self.next;
        let name = self.new_name()?.folded;
        let written = self.written_since(start).unwrap_or_default().to_owned();
        let into = Into {
            first,
            after: self.next,
            name,
            written,
            at,
        };
        match self.into.replace(into) {
            Some(_) => Err(SqlError::unsupported(Construct::Clause, at)),
            None => Ok(()),
        }
    }

    /// `whole`, which began at the token `first`, or the table that it makes if it says `INTO`.
    pub(super) fn made_table(&mut self, whole: Whole, first: usize) -> Result<Whole, SqlError> {
        let Some(into) = self.into.take() else {
            return Ok(whole);
        };
        let start = |index: usize| self.tokens.get(index).map(|token| token.start);
        let end = |index: usize| {
            self.tokens
                .get(index.checked_sub(1)?)
                .map(|token| token.end)
        };
        let said = |from: Option<usize>, to: Option<usize>| self.sql.get(from?..to?);
        let before = said(start(first), end(into.first)).unwrap_or_default();
        if !matches!(whole.statement, Statement::Query(_)) || !is_outermost(before)? {
            return Err(SqlError::unsupported(Construct::Clause, into.at));
        }
        self.is_of_data(into.at)?;
        let after = said(start(into.after), end(self.next)).unwrap_or_default();
        let filled = FillTable {
            name: into.name,
            written: into.written,
            existing: OnExisting::Refuse,
            columns: Vec::new(),
            query: format!("{before} {after}"),
            rows: Filling::Queried,
            at: into.at,
        };
        Ok(Whole {
            asides: Vec::new(),
            statement: Statement::FillTable(filled),
        })
    }
}

/// Whether what comes after `before`, which begins a query, is in the first operand of that, and in
/// no other query within it.
fn is_outermost(before: &str) -> Result<bool, SqlError> {
    let mut open = 0_usize;
    for token in lexer::tokens(before)? {
        match &token.kind {
            Kind::Symbol(Symbol::Open) => open = open.saturating_add(1),
            Kind::Symbol(Symbol::Close) => open = open.saturating_sub(1),
            Kind::Word(word) if open == 0 && OPERATORS.contains(&word.as_str()) => {
                return Ok(false);
            }
            Kind::Word(_)
            | Kind::Quoted(_)
            | Kind::Text(_)
            | Kind::Number(_)
            | Kind::Parameter(_)
            | Kind::Symbol(_)
            | Kind::Other(_)
            | Kind::End => {}
        }
    }
    Ok(open == 0)
}
