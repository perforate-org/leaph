//! What a statement does to the connection: what it sets of it, by `set_config`, and which locks
//! it takes for it.

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Keyword, ValueType};
use leaph_gql_eval::store::store;

use crate::syntax::ast::{
    Argument, Expr, ExprKind, Function, Operator, Query, SelectItem, Statement, TableSource, Type,
    Whole,
};
use crate::{Construct, Location, Set, SetFor, SetOf, SetTo, SqlError, Term};

/// What `whole` sets, where `setters` are all calls of `set_config` in it.
pub(crate) fn of(whole: &Whole, setters: &[Location]) -> Result<Vec<Set>, SqlError> {
    if let ([_], Some(set)) = (setters, known(whole)) {
        return Ok(vec![set]);
    }
    let calls = once(whole, setters)?;
    let sets = calls.into_iter().map(|call| {
        let set = set(call);
        set.ok_or_else(|| SqlError::unsupported(Construct::Function, call.at))
    });
    sets.collect()
}

/// What `SELECT set_config(name, value, …) FROM pg_settings WHERE name = 'name'` sets, whose only
/// row is of that setting, if `whole` is one.
fn known(whole: &Whole) -> Option<Set> {
    let Statement::Query(query) = &whole.statement else {
        return None;
    };
    let ([item], [from]) = (query.items.as_slice(), query.from.as_slice()) else {
        return None;
    };
    let is_of_settings = matches!(
        &from.first.source,
        TableSource::Named { label, .. } if label.folded == "pg_settings"
    );
    let is_plain = from.joins.is_empty()
        && query.group_by.is_none()
        && query.having.is_none()
        && query.limit.is_none()
        && query.offset.is_none();
    if !is_of_settings || !is_plain {
        return None;
    }
    let ExprKind::Binary(column, Operator::Compare(CmpOp::Eq), value) =
        &query.filter.as_ref()?.kind
    else {
        return None;
    };
    let ExprKind::Literal(Value::Text(name)) = &value.kind else {
        return None;
    };
    let [
        Argument::Value(of),
        Argument::Value(to),
        Argument::Value(term),
    ] = called(item)?.args.as_slice()
    else {
        return None;
    };
    if !is_name(column) || !is_name(of) {
        return None;
    }
    Some(Set {
        name: name.clone(),
        to: given(to)?,
        of: SetOf::Known,
        term: lasting(term)?,
    })
}

/// Whether `expr` is the column called `name`.
fn is_name(expr: &Expr) -> bool {
    matches!(&expr.kind, ExprKind::Column { column, .. } if column.folded == "name")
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
        Argument::Value(term),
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
        of: SetOf::Any,
        term: lasting(term)?,
    })
}

/// `expr` without what says that it is a text or a truth value.
fn bare(expr: &Expr) -> &Expr {
    if let ExprKind::Cast(inner, Type::Value(ValueType::String { .. } | ValueType::Bool { .. })) =
        &expr.kind
    {
        bare(inner)
    } else {
        expr
    }
}

/// The value that `expr` gives.
fn given(expr: &Expr) -> Option<SetTo> {
    let expr = bare(expr);
    if let ExprKind::Literal(Value::Text(text)) = &expr.kind {
        Some(SetTo::Text(text.clone()))
    } else if let ExprKind::Parameter(name) | ExprKind::Given(name, _) = &expr.kind {
        Some(SetTo::Parameter(name.clone()))
    } else {
        matches!(expr.kind, ExprKind::Literal(Value::Null)).then_some(SetTo::First)
    }
}

/// Has the last argument of `set_config`, which is `expr`, be a truth value where it is a
/// parameter: a client is told so, and sends one.
pub(crate) fn told(expr: &mut Expr) {
    if let ExprKind::Parameter(name) = &expr.kind {
        let inner = Expr {
            kind: ExprKind::Parameter(name.clone()),
            at: expr.at,
        };
        expr.kind = ExprKind::Cast(Box::new(inner), Type::Value(truth()));
    }
}

fn truth() -> ValueType {
    ValueType::Bool {
        keyword: Keyword::new("BOOL"),
    }
}

/// How long a setting is set where `expr` says whether that is for the transaction only.
fn lasting(expr: &Expr) -> Option<SetFor> {
    let expr = bare(expr);
    if let ExprKind::Parameter(name) | ExprKind::Given(name, _) = &expr.kind {
        return Some(SetFor::Parameter(name.clone()));
    }
    let ExprKind::Literal(value) = &expr.kind else {
        return None;
    };
    // NULL stays what it is.
    let is_local = store(value.clone(), &truth()).ok()? == Value::Bool(true);
    Some(SetFor::Said(if is_local {
        Term::Transaction
    } else {
        Term::Connection
    }))
}
