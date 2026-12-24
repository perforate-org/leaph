//! `RETURNING`: the rows that a change to a table gives back.
//!
//! A change ends in the rows it changed, as GQL has it, where each is asked for: `INSERT` of
//! several rows, which one GQL `INSERT` adds at once, then tells them apart again with a `FOR`
//! over what it added, and `DELETE` reads what it is to return before it takes the rows away.

use leaph_gql::ast::{
    Expr, ExprKind, ForStatement, LetBinding, LetStatement, ResultStatement, ReturnBody,
    ReturnStatement, SetQuantifier, SimpleQueryStatement,
};
use leaph_gql::token::Span;

use super::expr::Scope;
use super::table::Table;
use super::{Selected, variable};
use crate::error::{Construct, SqlError};
use crate::syntax::ast as sql;

/// The rows that a change ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rows {
    /// Whatever it takes to make the change.
    Any,
    /// One for each row of the table that is changed.
    Each,
}

/// What a change gives back.
pub(crate) enum Returning {
    /// Nothing, after rows that are these.
    Nothing(Rows),
    /// These columns of each row that is changed.
    Columns(Selected),
}

impl Returning {
    /// `items` of each row of `changed`, whose rows `table` reads; or `rows` when there are no
    /// items.
    pub(crate) fn of(
        items: &[sql::SelectItem],
        rows: Rows,
        (changed, table): (&sql::TableRef, &Table),
    ) -> Result<Self, SqlError> {
        if items.is_empty() {
            return Ok(Self::Nothing(rows));
        }
        let selected = Selected::lower(items, Scope::new(std::slice::from_ref(table)))?;
        if selected.has_aggregate() {
            return Err(SqlError::unsupported(Construct::Function, changed.at));
        }
        Ok(Self::Columns(selected))
    }

    /// The rows that the change is to end in.
    pub(crate) const fn rows(&self) -> Rows {
        match self {
            Self::Nothing(rows) => *rows,
            Self::Columns(_) => Rows::Each,
        }
    }

    /// The statement that keeps what is to be returned of rows that go, if anything is.
    pub(crate) fn kept(&mut self) -> Option<SimpleQueryStatement> {
        let Self::Columns(selected) = self else {
            return None;
        };
        let bindings = selected.items.iter_mut().enumerate().map(|(n, item)| {
            let bound = format!("__returned{n}");
            LetBinding {
                span: Span::DUMMY,
                variable: bound.clone(),
                value: std::mem::replace(&mut item.expr, variable(bound)),
            }
        });
        Some(SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings: bindings.collect(),
        }))
    }

    /// The `RETURN` that ends the change, if it returns anything, and what SQL calls each
    /// column.
    pub(crate) fn into_result(self) -> (Option<ResultStatement>, Vec<String>) {
        let Self::Columns(selected) = self else {
            return (None, Vec::new());
        };
        let result = ResultStatement::Return(Box::new(ReturnStatement {
            span: Span::DUMMY,
            set_quantifier: SetQuantifier::None,
            body: ReturnBody::Items {
                items: selected.items,
                group_by: None,
                having: None,
                order_by: None,
                limit: None,
                offset: None,
            },
        }));
        (Some(result), selected.names)
    }
}

/// What the rows that an `INSERT` adds bind to, and what tells them apart afterwards.
pub(crate) enum Added {
    /// Each to a name of its own.
    Apart,
    /// The only one to the variable of the table.
    Alone,
}

impl Added {
    /// How `count` rows are bound that are to be told apart as `rows` says.
    pub(crate) const fn of(count: usize, rows: Rows) -> Self {
        match (count, rows) {
            (1, Rows::Each) => Self::Alone,
            _ => Self::Apart,
        }
    }

    /// The variable of row `n`: `of_table`, or else `prefix` and the number.
    pub(crate) fn variable(&self, n: usize, of_table: &str, prefix: &str) -> String {
        match self {
            Self::Apart => format!("{prefix}{n}"),
            Self::Alone => of_table.to_owned(),
        }
    }
}

/// `FOR variable IN [entries]`: a row for each of `entries`.
pub(crate) fn each(variable: String, entries: Vec<Expr>) -> SimpleQueryStatement {
    SimpleQueryStatement::For(ForStatement {
        span: Span::DUMMY,
        variable,
        list: Expr::new(ExprKind::ListLiteral(entries)),
        ordinality: None,
    })
}
