//! What a statement sets of the connection, by `set_config`.

use leaph_gql::Value;
use leaph_gql::postgres::CatalogFunction;

use crate::syntax::ast::{Argument, Expr, ExprKind, Function, Query, SelectItem, Statement, Whole};
use crate::{Construct, Location, Set, SetTo, SqlError};

/// What `whole` sets, where `setters` are all calls of `set_config` in it.
///
/// Each must be a column of its own, of a query that gives one row whatever there is: elsewhere it
/// could be called for some rows, and those are not known here.
pub(crate) fn of(whole: &Whole, setters: &[Location]) -> Result<Vec<Set>, SqlError> {
    let query = if let Statement::Query(query) = &whole.statement {
        Some(query).filter(|query| is_one_row(query))
    } else {
        None
    };
    let columns = query.into_iter().flat_map(|query| &query.items);
    let mut calls = columns.filter_map(called);
    let mut sets = Vec::new();
    for at in setters {
        let call = calls.next().filter(|call| call.at == *at);
        let set = call.and_then(set);
        sets.push(set.ok_or_else(|| SqlError::unsupported(Construct::Function, *at))?);
    }
    Ok(sets)
}

/// Whether `query` gives one row whatever there is.
fn is_one_row(query: &Query) -> bool {
    query.from.is_empty()
        && query.filter.is_none()
        && query.having.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
}

/// The call of `set_config` that `item` is.
fn called(item: &SelectItem) -> Option<&Function> {
    let SelectItem::Expr { expr, .. } = item else {
        return None;
    };
    let ExprKind::Function(function) = &expr.kind else {
        return None;
    };
    let is_setter = CatalogFunction::named(&function.name) == Some(CatalogFunction::SetSetting);
    is_setter.then_some(function)
}

/// What `call` sets.
fn set(call: &Function) -> Option<Set> {
    let [
        Argument::Value(name),
        Argument::Value(to),
        Argument::Value(_),
    ] = call.args.as_slice()
    else {
        return None;
    };
    let ExprKind::Literal(Value::Text(name)) = &name.kind else {
        return None;
    };
    Some(Set {
        name: name.clone(),
        to: given(to)?,
    })
}

/// The value that `expr` gives.
fn given(expr: &Expr) -> Option<SetTo> {
    if let ExprKind::Literal(Value::Text(text)) = &expr.kind {
        Some(SetTo::Text(text.clone()))
    } else if let ExprKind::Parameter(name) = &expr.kind {
        Some(SetTo::Parameter(name.clone()))
    } else {
        matches!(expr.kind, ExprKind::Literal(Value::Null)).then_some(SetTo::First)
    }
}
