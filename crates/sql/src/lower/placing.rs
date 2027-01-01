//! Where in a query something is that only the whole of it tells to be wrong.

use crate::error::{Location, SqlError};
use crate::syntax::ast::{Expr, ExprKind, FromItem, Query, SelectItem, TableRef, TableSource};

use super::function::is_aggregate;

/// `why` `query` is refused, with where that is, if `why` does not say so itself.
pub(super) fn placed(mut why: SqlError, query: &Query) -> SqlError {
    if let SqlError::UngroupedColumn {
        column,
        at: at @ None,
    } = &mut why
    {
        *at = ungrouped(query, column);
    } else if let SqlError::NoColumns {
        table,
        at: at @ None,
    } = &mut why
    {
        *at = query.from.iter().find_map(|item| read(item, table));
    }
    why
}

/// Where what `query` returns begins.
pub(super) fn selected(query: &Query) -> Location {
    match query.items.first() {
        Some(SelectItem::Expr { expr, .. }) => expr.at,
        Some(SelectItem::Star | SelectItem::TableStar(_)) | None => query.at,
    }
}

/// Where `query` reads `column`, `table.column`, of a row that stands for a group.
fn ungrouped(query: &Query, column: &str) -> Option<Location> {
    let (of, name) = column.rsplit_once('.').unwrap_or(("", column));
    let items = query.items.iter().filter_map(|item| match item {
        SelectItem::Expr { expr, .. } => Some(expr),
        SelectItem::Star | SelectItem::TableStar(_) => None,
    });
    let sorted = query.order_by.iter().map(|key| &key.expr);
    let mut read = query.having.iter().chain(items).chain(sorted);
    read.find_map(|expr| outside(expr, of, name))
}

/// Where `expr` reads the column `name` of the table `of` outside an aggregate.
fn outside(expr: &Expr, of: &str, name: &str) -> Option<Location> {
    if let ExprKind::Column { table, column } = &expr.kind {
        let is_of = table.as_ref().is_none_or(|table| table.table == of);
        return (is_of && column.names(name)).then_some(expr.at);
    }
    if let ExprKind::Function(function) = &expr.kind
        && is_aggregate(&function.name)
    {
        return None;
    }
    let mut inner = expr.children().into_iter();
    inner.find_map(|inner| outside(inner, of, name))
}

/// Where `item` of a `FROM` reads the table that it calls `name`.
fn read(item: &FromItem, name: &str) -> Option<Location> {
    let joined = item.joins.iter().map(|join| &join.table);
    let mut tables = std::iter::once(&item.first).chain(joined);
    tables.find_map(|TableRef { at, source, alias }| {
        let own = match source {
            TableSource::Joined(item) => return read(item, name),
            TableSource::Named { label, .. } => Some(&label.folded),
            TableSource::Graph(_) | TableSource::Derived { .. } => None,
        };
        let called = alias.as_ref().or(own)?;
        (called == name).then_some(*at)
    })
}
