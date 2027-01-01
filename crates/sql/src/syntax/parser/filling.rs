//! Tables that are made as something else is: `CREATE TABLE … AS`, `SELECT … INTO` and `LIKE`.

use std::collections::BTreeSet;
use std::ops::Range;

use super::super::ast::{Statement, Whole};
use super::super::lexer::{self, Kind, Symbol};
use super::Parser;
use crate::error::{Construct, Location, SqlError};
use crate::schema::{FillTable, Filling, Included, Like, LikeTable, OnExisting};
use crate::views::Naming;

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
            || self.at_commit()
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
        self.on_commit()?;
        self.expect("as")?;
        let first = self.next;
        // It is read for what is wrong with it: the host reads it again.
        let _query = self.query()?;
        self.is_of_data(at)?;
        let query = self.written_since(first).unwrap_or_default().to_owned();
        let rows = self.filling()?;
        Ok(Statement::FillTable(FillTable {
            name,
            written,
            existing,
            columns: columns.into_iter().map(|column| column.folded).collect(),
            query,
            rows,
            view: None,
            at,
        }))
    }

    /// `[WITH [NO] DATA]`
    pub(super) fn filling(&mut self) -> Result<Filling, SqlError> {
        if !self.eat("with") {
            return Ok(Filling::Queried);
        }
        let is_empty = self.eat("no");
        self.expect("data")?;
        Ok(if is_empty {
            Filling::Nothing
        } else {
            Filling::Queried
        })
    }

    /// `LIKE table [INCLUDING …] [EXCLUDING …]`, and the tokens that it is of.
    pub(super) fn likeness(&mut self) -> Result<(Like, Range<usize>), SqlError> {
        let start = self.next;
        self.expect("like")?;
        let first = self.next;
        let _other = self.host_name(Naming::There)?;
        let written = self.written_since(first).unwrap_or_default().to_owned();
        let mut included = BTreeSet::new();
        loop {
            let is_in = self.eat("including");
            if !is_in && !self.eat("excluding") {
                break;
            }
            let word = self.kind(0).clone();
            let said =
                |name: &str| matches!(&word, Kind::Word(word) if word == name || word == "all");
            let all = Included::ALL.iter().filter(|(name, _)| said(name));
            let what: Vec<_> = all.map(|(_, what)| *what).collect();
            if what.is_empty() {
                return Err(self.error("what to take along"));
            }
            self.bump();
            if is_in {
                included.extend(what);
            } else {
                included.retain(|one| !what.contains(one));
            }
        }
        Ok((Like { written, included }, start..self.next))
    }

    /// The statement that is over now and began at the token `start` after `CREATE`, with `likes`.
    pub(super) fn likened(
        &self,
        (name, written, existing): (String, String, OnExisting),
        start: usize,
        likes: Vec<(Like, Range<usize>)>,
    ) -> Statement {
        let said = |from: usize, to: usize| {
            let tokens = self.tokens.get(from..to)?;
            let text = tokens.first()?.start..tokens.last()?.end;
            self.sql.get(text)
        };
        let next = likes.iter().skip(1).map(|(_, place)| place.start);
        let ends: Vec<_> = next.chain([self.next]).collect();
        let create = match self.made_for() {
            Naming::Temporary => "CREATE TEMPORARY ",
            Naming::New | Naming::There | Naming::Called => "CREATE ",
        };
        let first = likes.first().map_or(self.next, |(_, place)| place.start);
        let likes = likes.into_iter().zip(ends).map(|((like, place), end)| {
            let after = said(place.end, end).unwrap_or_default();
            (like, [" ", after, " "].concat())
        });
        Statement::LikeTable(LikeTable {
            name,
            written,
            existing,
            start: [create, said(start, first).unwrap_or_default(), " "].concat(),
            likes: likes.collect(),
        })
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

    /// Whether a word comes next that is not the last before something else.
    fn names_next(&self) -> bool {
        matches!(self.kind(1), Kind::Quoted(_))
            || matches!(self.kind(1), Kind::Word(word) if word != "from")
    }

    /// `[INTO [TEMPORARY] [TABLE] name]`, after what a `SELECT` gives.
    pub(super) fn into(&mut self) -> Result<(), SqlError> {
        let (at, first) = (self.at(), self.next);
        if !self.eat("into") {
            return Ok(());
        }
        // It may be what the table is called.
        if self.names_next() {
            let _temporary = self.is_passing();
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
            view: None,
            at: into.at,
        };
        Ok(Whole {
            asides: Vec::new(),
            statement: Statement::FillTable(filled),
            length: whole.length,
        })
    }
}

/// Whether what comes after `before`, which begins a query, is in the first operand of that, and in
/// no other query within it.
fn is_outermost(before: &str) -> Result<bool, SqlError> {
    let mut open = 0_usize;
    for token in lexer::tokens(before) {
        match &token?.kind {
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
