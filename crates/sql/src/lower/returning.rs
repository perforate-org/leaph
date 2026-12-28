//! `RETURNING`: the rows that a change to a table gives back.
//!
//! A change ends in the rows it changed, as GQL has it, where each is asked for: `INSERT` of
//! several rows, which one GQL `INSERT` adds at once, then tells them apart again with a `FOR`
//! over what it added, and `DELETE` reads what it is to return before it takes the rows away.
//!
//! What is asked of other rows is asked of those that were there before the statement, while the
//! row that is given back is as the change leaves it. Such a change is therefore done aside: it
//! ends in all there is to read of its rows, and a query of those gives back what is asked for.

use leaph_gql::ast::{
    AsideStatement, CompositeQueryExpr, Expr, ExprKind, ForStatement, LetBinding, LetStatement,
    ReturnItem, SimpleQueryStatement,
};
use leaph_gql::token::Span;
use leaph_gql_planner::linear_query_referenced_variables;

use super::expr::Scope;
use super::subquery::Subqueries;
use super::table::{Kept, Table};
use super::{Called, Heading, Nest, Selected, linear, return_item, returning_items, variable};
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
    /// These items of each row that is changed, to the query that gives back what is asked for.
    Asked(Vec<ReturnItem>, Query),
}

/// What gives back the columns of rows that a change has ended in.
pub(crate) struct Query {
    /// The variable that holds the list of those rows.
    held: String,
    /// What binds each of them, and asks for what the columns read.
    parts: Vec<SimpleQueryStatement>,
    /// The columns.
    selected: Selected,
}

/// A change with what it gives back.
pub(crate) struct Ended {
    /// What is done before the body, which need not be the change itself.
    pub(crate) before: Vec<SimpleQueryStatement>,
    /// What gives the rows.
    pub(crate) body: CompositeQueryExpr,
    /// What SQL calls each column.
    pub(crate) headings: Vec<Heading>,
}

impl Returning {
    /// `items` of each row of `changed`, read of it, the first of `tables`, and of the others; or
    /// `rows` when there are no items.
    pub(super) fn of(
        items: &[sql::SelectItem],
        rows: Rows,
        (changed, tables): (&sql::TableRef, &[Table]),
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        if items.is_empty() {
            return Ok(Self::Nothing(rows));
        }
        let returning = if items.iter().any(sql::SelectItem::has_call) {
            Self::asked(items, tables, nest)?
        } else {
            Self::Columns(Selected::lower(items, &Called::AsWritten, |_| {
                Scope::new(tables)
            })?)
        };
        let (Self::Columns(selected) | Self::Asked(_, Query { selected, .. })) = &returning else {
            return Ok(returning);
        };
        if selected.has_aggregate() {
            return Err(SqlError::unsupported(Construct::Function, changed.at));
        }
        Ok(returning)
    }

    /// `items`, which ask for more than is in the rows of `tables`.
    fn asked(
        items: &[sql::SelectItem],
        tables: &[Table],
        nest: Nest<'_>,
    ) -> Result<Self, SqlError> {
        let n = nest.tally.take();
        let mut kept = Kept::by(format!("__k{n}"));
        let tables = tables.iter().map(|table| table.kept(&mut kept));
        let tables: Vec<Table> = tables.collect::<Result<_, _>>()?;
        let asking = Subqueries::new(nest);
        let selected = Selected::lower(items, &Called::AsWritten, |_| {
            Scope::new(&tables).lowering(&asking)
        })?;
        let asks = linear(
            asking.into_calls(),
            Some(returning_items(selected.items.clone())),
        );
        let read = linear_query_referenced_variables(&asks.left);
        let row = format!("__d{n}");
        let kept = kept.read(|name| read.contains(name));
        let bindings = kept.iter().map(|(name, _)| LetBinding {
            span: Span::DUMMY,
            variable: name.clone(),
            value: Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(variable(row.clone())),
                property: name.clone(),
            }),
        });
        let bindings = bind(bindings.collect());
        let held = format!("__w{n}");
        let mut parts = vec![each_of(row, variable(held.clone())), bindings];
        parts.extend(asks.left.parts);
        let kept = kept
            .into_iter()
            .map(|(name, value)| return_item(value, name));
        let query = Query {
            held,
            parts,
            selected,
        };
        Ok(Self::Asked(kept.collect(), query))
    }

    /// The items that the change returns.
    fn items(&mut self) -> &mut [ReturnItem] {
        match self {
            Self::Nothing(_) => &mut [],
            Self::Columns(selected) => &mut selected.items,
            Self::Asked(items, _) => items,
        }
    }

    /// What it reads.
    pub(crate) fn values(&mut self) -> impl Iterator<Item = &mut Expr> {
        self.items().iter_mut().map(|item| &mut item.expr)
    }

    /// The rows that the change is to end in.
    pub(crate) const fn rows(&self) -> Rows {
        match self {
            Self::Nothing(rows) => *rows,
            Self::Columns(_) | Self::Asked(..) => Rows::Each,
        }
    }

    /// The statement that keeps what is to be returned of rows that go, if anything is.
    pub(crate) fn kept(&mut self) -> Option<SimpleQueryStatement> {
        let bindings = self.values().enumerate().map(|(n, value)| {
            let bound = format!("__returned{n}");
            LetBinding {
                span: Span::DUMMY,
                variable: bound.clone(),
                value: std::mem::replace(value, variable(bound)),
            }
        });
        let bindings: Vec<LetBinding> = bindings.collect();
        (!bindings.is_empty()).then(|| bind(bindings))
    }

    /// The change that `parts` make, ended in what it returns once that is `called` as it is to
    /// be.
    pub(crate) fn ending(
        self,
        parts: Vec<SimpleQueryStatement>,
        called: impl FnOnce(&mut Selected),
    ) -> Ended {
        let (aside, parts, mut selected) = match self {
            Self::Nothing(_) => {
                return Ended {
                    before: Vec::new(),
                    body: linear(parts, None),
                    headings: Vec::new(),
                };
            }
            Self::Columns(selected) => (None, parts, selected),
            Self::Asked(items, query) => {
                let change = AsideStatement {
                    span: Span::DUMMY,
                    variable: query.held,
                    body: Box::new(linear(parts, Some(returning_items(items)))),
                };
                let aside = SimpleQueryStatement::Aside(change);
                (Some(aside), query.parts, query.selected)
            }
        };
        called(&mut selected);
        Ended {
            before: aside.into_iter().collect(),
            body: linear(parts, Some(returning_items(selected.items))),
            headings: selected.names,
        }
    }
}

/// `LET` of `bindings`.
const fn bind(bindings: Vec<LetBinding>) -> SimpleQueryStatement {
    SimpleQueryStatement::Let(LetStatement {
        span: Span::DUMMY,
        bindings,
    })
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
    each_of(variable, Expr::new(ExprKind::ListLiteral(entries)))
}

/// `FOR variable IN list`: a row for each entry of `list`.
pub(crate) const fn each_of(variable: String, list: Expr) -> SimpleQueryStatement {
    SimpleQueryStatement::For(ForStatement {
        span: Span::DUMMY,
        variable,
        list,
        ordinality: None,
    })
}
