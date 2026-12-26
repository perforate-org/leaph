//! `WITH RECURSIVE`: a query that reads the rows it gave itself.

use leaph_gql::ast::{Expr, ExprKind, FixpointStatement, ForStatement, SimpleQueryStatement};
use leaph_gql::token::Span;

use super::derived::Bound;
use super::shown::Look;
use super::table::{Column, Naming};
use super::{Called, Nest, query_in, variable};
use crate::error::{Misrecursion, SqlError};
use crate::syntax::ast as sql;

/// The recursive queries that a query is a part of the step of, the innermost first.
#[derive(Clone, Copy)]
pub(super) enum Around<'a> {
    /// There is none.
    Nothing,
    /// This, and those around it.
    Step(&'a Newest, &'a Self),
    /// Those around it, which it may not read, for this reason.
    Past(Misrecursion, &'a Self),
}

/// The newest rows of a recursive query, as its step reads them.
pub(super) struct Newest {
    /// The number of the query.
    number: usize,
    /// The variable of the list of them.
    variable: String,
    /// What each column is called, the field of a row that holds it and what is known of its
    /// values.
    columns: Vec<(String, String, Look)>,
}

impl Around<'_> {
    /// The statement that binds each of the newest rows of the query that reads `itself`, number
    /// `n` of the subqueries, and its columns.
    pub(super) fn newest(&self, itself: &sql::Itself, n: usize) -> Result<Bound, SqlError> {
        let mut around = self;
        let mut refused = None;
        let newest = loop {
            around = match around {
                // The parser gives the number of a query to what is within its step only.
                Around::Nothing => return Err(itself.refused(Misrecursion::First)),
                Around::Step(newest, _) if newest.number == itself.number => break *newest,
                Around::Step(_, around) => around,
                Around::Past(why, around) => {
                    refused = Some(*why);
                    around
                }
            };
        };
        if let Some(why) = refused {
            return Err(itself.refused(why));
        }
        Ok(newest.rows(format!("__d{n}")))
    }
}

impl Newest {
    /// The statement that binds each of the rows to `row`, and what reads the columns of it.
    fn rows(&self, row: String) -> Bound {
        let columns = self.columns.iter().map(|(name, field, look)| Column {
            name: name.clone(),
            read: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(variable(row.clone())),
                property: field.clone(),
            }),
            look: look.clone(),
        });
        let columns = columns.collect();
        let rows = ForStatement {
            span: Span::DUMMY,
            variable: row,
            list: variable(self.variable.clone()),
            ordinality: None,
        };
        (SimpleQueryStatement::For(rows), columns)
    }
}

/// The statement that binds the rows of `query`, number `n` of the subqueries, and its columns.
pub(super) fn rows(query: &sql::Recursive, nest: Nest<'_>, n: usize) -> Result<Bound, SqlError> {
    let prefix = format!("__d{n}_");
    let numbered = || Called::Numbered(prefix.clone());
    let (first, headings) = query_in(&query.first, nest, numbered())?;
    let columns = headings.into_iter().enumerate().map(|(index, heading)| {
        let named = query.columns.get(index);
        let name = named.map_or(heading.name, |name| name.folded.clone());
        (name, format!("{prefix}{index}"), heading.look)
    });
    let newest = Newest {
        number: query.number,
        variable: format!("__r{n}"),
        columns: columns.collect(),
    };
    let nest = Nest {
        naming: Naming::Fresh(nest.tally.take()),
        around: &Around::Step(&newest, nest.around),
        ..nest
    };
    let (step, others) = query_in(&query.step, nest, numbered())?;
    if others.len() != newest.columns.len() {
        return Err(SqlError::InsertArity {
            columns: newest.columns.len(),
            values: others.len(),
        });
    }
    let rows = FixpointStatement {
        span: Span::DUMMY,
        first: Box::new(first),
        newest: newest.variable,
        step: Box::new(step),
        kept: query.kept,
    };
    let columns = newest
        .columns
        .into_iter()
        .map(|(name, field, look)| Column {
            name,
            read: variable(field),
            look,
        });
    Ok((SimpleQueryStatement::Fixpoint(rows), columns.collect()))
}
