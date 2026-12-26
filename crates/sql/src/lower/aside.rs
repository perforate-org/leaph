//! The changes that `WITH` names, and the rows that a variable holds the list of.
//!
//! Each change is an [`AsideStatement`] before the statement that `WITH` stands before, and what
//! it returns a list that is read wherever its name is.

use leaph_gql::ast::{AsideStatement, Expr, ExprKind, ForStatement, SimpleQueryStatement};
use leaph_gql::token::Span;

use super::derived::Bound;
use super::returning::Rows;
use super::shown::Look;
use super::table::Column;
use super::{Nest, dml, linear, variable};
use crate::error::SqlError;
use crate::syntax::ast as sql;

/// Rows that a variable holds the list of.
pub(super) struct Held {
    /// The variable.
    pub(super) variable: String,
    /// The columns, in order.
    pub(super) columns: Vec<Field>,
}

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
        let rows = ForStatement {
            span: Span::DUMMY,
            variable: row,
            list: variable(self.variable.clone()),
            ordinality: None,
        };
        (SimpleQueryStatement::For(rows), columns)
    }
}

/// The statement that makes `change`, which `WITH` names, and the rows that it returns.
pub(super) fn of(
    change: &sql::Change,
    nest: Nest<'_>,
) -> Result<(SimpleQueryStatement, Held), SqlError> {
    let variable = format!("__w{}", nest.tally.take());
    let prefix = format!("{variable}_");
    let (parts, returning) = dml::change(change, nest, Rows::Any)?;
    let (result, headings) = returning.into_numbered(&prefix);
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
        body: Box::new(linear(parts, result)),
    };
    Ok((SimpleQueryStatement::Aside(aside), held))
}
