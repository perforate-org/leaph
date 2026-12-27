//! What a statement does to the connection: what it sets of it, by `set_config`, and which locks
//! it takes for it.

use leaph_gql::Value;

use crate::syntax::ast::{Argument, Expr, ExprKind, Function, Query, SelectItem, Statement, Whole};
use crate::{Construct, Location, Set, SetTo, SqlError};

/// What `whole` sets, where `setters` are all calls of `set_config` in it.
pub(crate) fn of(whole: &Whole, setters: &[Location]) -> Result<Vec<Set>, SqlError> {
    let calls = once(whole, setters)?;
    let sets = calls.into_iter().map(|call| {
        let set = set(call);
        set.ok_or_else(|| SqlError::unsupported(Construct::Function, call.at))
    });
    sets.collect()
}

/// The calls in `whole` that are `at` these places, each of which is made once.
///
/// Each must be a column of its own, of a query that gives one row whatever there is: elsewhere it
/// could be made for some rows, and those are not known here.
pub(crate) fn once<'w>(whole: &'w Whole, at: &[Location]) -> Result<Vec<&'w Function>, SqlError> {
    let query = if let Statement::Query(query) = &whole.statement {
        Some(query).filter(|query| is_one_row(query))
    } else {
        None
    };
    let columns = query.into_iter().flat_map(|query| &query.items);
    let calls: Vec<_> = columns.filter_map(called).collect();
    let made = at.iter().map(|at| {
        let call = calls.iter().find(|call| call.at == *at);
        call.copied()
            .ok_or_else(|| SqlError::unsupported(Construct::Function, *at))
    });
    made.collect()
}

/// Whether `query` gives one row whatever there is.
fn is_one_row(query: &Query) -> bool {
    query.from.is_empty()
        && query.filter.is_none()
        && query.having.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
}

/// The call that `item` is.
fn called(item: &SelectItem) -> Option<&Function> {
    let SelectItem::Expr { expr, .. } = item else {
        return None;
    };
    if let ExprKind::Function(function) = &expr.kind {
        Some(function)
    } else {
        None
    }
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
