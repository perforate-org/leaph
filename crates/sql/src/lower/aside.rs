//! What `WITH` names to be done once, and the rows that a variable holds the list of.
//!
//! Each is an [`AsideStatement`] before the statement that `WITH` stands before, and what
//! it returns a list that is read wherever its name is.

use leaph_gql::ast::{AsideStatement, Expr, ExprKind, SimpleQueryStatement};
use leaph_gql::token::Span;

use super::derived::Bound;
use super::returning::{Ended, Rows, each_of};
use super::shown::Look;
use super::table::{Column, Naming};
use super::{Called, Nest, Queried, dml, query_in, variable};
use crate::Source;
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// Rows that a variable holds the list of.
pub(super) struct Held {
    /// The variable.
    pub(super) variable: String,
    /// The columns, in order.
    pub(super) columns: Vec<Field>,
}

/// What a statement is made of: what is done before it, and that.
pub(super) type Done = (Vec<SimpleQueryStatement>, Held);

/// A column of [`Held`] rows.
pub(super) struct Field {
    /// What it is called.
    pub(super) name: String,
    /// The field of a row that holds it.
    pub(super) held_by: String,
    /// What is known of its values.
    pub(super) look: Look,
}

impl Held {
    /// The statement that binds each of the rows to a variable numbered `n`, and what reads the
    /// columns of it.
    pub(super) fn rows(&self, n: usize) -> Bound {
        let row = format!("__d{n}");
        let columns = self.columns.iter().map(|column| Column {
            name: column.name.clone(),
            read: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(variable(row.clone())),
                property: column.held_by.clone(),
            }),
            look: column.look.clone(),
        });
        let columns = columns.collect();
        (each_of(row, variable(self.variable.clone())), columns)
    }
}

/// The statements that do `aside`, and the rows that it returns.
pub(super) fn of(aside: &sql::Aside, nest: Nest<'_>) -> Result<Done, SqlError> {
    let variable = format!("__w{}", nest.tally.take());
    let prefix = format!("{variable}_");
    let ended = match aside {
        sql::Aside::Change(change) => {
            nest.tally.read(Source::Own)?;
            let changed = dml::change(change, change.returning(), nest, Rows::Any)?;
            changed.ending(|selected| selected.number(&prefix))
        }
        sql::Aside::Query(query) => {
            let naming = Naming::Fresh(nest.tally.take());
            let nest = Nest { naming, ..nest };
            let Queried { body, headings, .. } =
                query_in(query, nest, Called::Numbered(prefix.clone()))?;
            Ended {
                before: Vec::new(),
                body,
                headings,
            }
        }
    };
    Ok(held(ended, variable, &prefix))
}

/// What does the same as `ended`, and has `variable` hold its rows, whose columns are named
/// `prefix` and their number.
pub(super) fn held(ended: Ended, variable: String, prefix: &str) -> Done {
    let Ended {
        mut before,
        body,
        headings,
    } = ended;
    let columns = headings
        .into_iter()
        .enumerate()
        .map(|(index, heading)| Field {
            name: heading.name,
            held_by: format!("{prefix}{index}"),
            look: heading.look,
        });
    let held = Held {
        variable: variable.clone(),
        columns: columns.collect(),
    };
    let aside = AsideStatement {
        span: Span::DUMMY,
        variable,
        body: Box::new(body),
    };
    before.push(SimpleQueryStatement::Aside(aside));
    (before, held)
}
