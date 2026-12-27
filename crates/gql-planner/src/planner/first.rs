//! Finds the windows of which only the first rows of each part are asked for.
//!
//! `row_number() OVER (PARTITION BY team ORDER BY pay DESC) <= 3` is how SQL asks for three rows of
//! each team. Who runs the window need not hold and order the others, as nothing is made of them:
//! what the window says of a row does not depend on those after it. Where all rows are one part,
//! they are the first by `ORDER BY` and `LIMIT`, which an index may have in order.

use std::borrow::Cow;

use leaph_gql::Value;
use leaph_gql::ast::{
    CmpOp, Expr, ExprKind, LimitClause, LinearQueryStatement, ObjectName, Ranking,
    SimpleQueryStatement, WindowFunction, WindowStatement,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::match_plan::flatten_conjunction;
use crate::plan::{FirstRows, PlanOp};
use crate::pushdown::collect_variables_ref;

/// `query` with a `LIMIT` before each window that numbers all rows, of which only the first are
/// asked for. The window that is asked so comes last of those next to it, as they see all rows.
pub(super) fn only_first(query: Cow<'_, LinearQueryStatement>) -> Cow<'_, LinearQueryStatement> {
    let is_window = |part: &_| matches!(part, SimpleQueryStatement::Window(_));
    if !query.parts.iter().any(is_window) {
        return query;
    }
    let mut query = query.into_owned();
    let mut parts = Vec::with_capacity(query.parts.len());
    let mut windows = Vec::new();
    let mut ahead = std::mem::take(&mut query.parts).into_iter().peekable();
    while let Some(part) = ahead.next() {
        let SimpleQueryStatement::Window(window) = part else {
            parts.push(part);
            continue;
        };
        windows.push(window);
        if ahead.peek().is_some_and(is_window) {
            continue;
        }
        let mut filters = Vec::new();
        while let Some(filter) =
            ahead.next_if(|part| matches!(part, SimpleQueryStatement::Filter(_)))
        {
            filters.push(filter);
        }
        parts.extend(asked_last(std::mem::take(&mut windows), &filters));
        parts.append(&mut filters);
    }
    query.parts = parts;
    Cow::Owned(query)
}

/// `windows`, which stand next to each other, with the one last of which `filters` ask for the
/// first rows only, and what gives it no others if it can be said.
fn asked_last(
    mut windows: Vec<WindowStatement>,
    filters: &[SimpleQueryStatement],
) -> Vec<SimpleQueryStatement> {
    let conditions = filters.iter().filter_map(|filter| match filter {
        SimpleQueryStatement::Filter(filter) => Some(&filter.condition),
        _ => None,
    });
    let conditions: Vec<_> = conditions.flat_map(flatten_conjunction).collect();
    let asked = windows.iter().enumerate().find_map(|(place, window)| {
        let first = first_rows(window, &conditions)?;
        let after = windows.iter().skip(place.saturating_add(1));
        (!after.into_iter().any(|other| reads(other, window))).then_some((place, first))
    });
    let mut limits = Vec::new();
    let mut last = None;
    if let Some((place, first)) = asked {
        let window = windows.remove(place);
        if window.partition_by.is_empty() && first.by == Ranking::RowNumber {
            limits.extend(window.order_by.clone().map(SimpleQueryStatement::OrderBy));
            limits.push(SimpleQueryStatement::Limit(LimitClause {
                span: Span::DUMMY,
                count: at_least_none(first.most),
            }));
        }
        last = Some(window);
    }
    let windows = windows.into_iter().map(SimpleQueryStatement::Window);
    let last = last.map(SimpleQueryStatement::Window);
    windows.chain(limits).chain(last).collect()
}

/// Whether `window` reads what `other` makes.
fn reads(window: &WindowStatement, other: &WindowStatement) -> bool {
    let mut reads = false;
    window.for_each_expr(|expr| {
        collect_variables_ref(expr, &mut |name| {
            reads |= other.items.iter().any(|item| item.variable == name);
        });
    });
    reads
}

/// `most` as a number of rows: none where it is less than that or `NULL`, as no number of a row is
/// at most either.
fn at_least_none(most: Expr) -> Expr {
    match most.kind {
        ExprKind::Literal(Value::Int64(most)) => Expr::int(most.max(0)),
        _ => Expr::new(ExprKind::FunctionCall {
            name: ObjectName::simple(PostgresFunction::Greatest.name()),
            args: vec![most, Expr::int(0)],
            distinct: false,
        }),
    }
}

/// Tells each window of `ops` which rows the filters right after it ask for.
pub(super) fn mark_first(ops: &mut [PlanOp]) {
    let mut conditions = Vec::new();
    for op in ops.iter_mut().rev() {
        match op {
            PlanOp::Filter { condition } => conditions.extend(flatten_conjunction(condition)),
            PlanOp::Window { window, first } => {
                *first = first_rows(window, &conditions);
                conditions.clear();
            }
            _ => conditions.clear(),
        }
    }
}

/// The rows of `window` that one of `conditions` asks for, if what is made of them can be told
/// without the others.
fn first_rows(window: &WindowStatement, conditions: &[Expr]) -> Option<FirstRows> {
    let functions = window.items.iter().map(|item| &item.function);
    if !functions.clone().all(looks_back) {
        return None;
    }
    conditions.iter().find_map(|condition| {
        let ExprKind::Compare { left, op, right } = &condition.kind else {
            return None;
        };
        let ranked = |expr: &Expr| {
            let ExprKind::Variable(name) = &expr.kind else {
                return None;
            };
            let mut items = window.items.iter();
            let item = items.find(|item| item.variable == *name)?;
            item.function.ranking()
        };
        let (by, is_below, most) = match (ranked(left), op, ranked(right)) {
            (Some(by), CmpOp::Le | CmpOp::Eq, None) => (by, false, right),
            (Some(by), CmpOp::Lt, None) => (by, true, right),
            (None, CmpOp::Ge | CmpOp::Eq, Some(by)) => (by, false, left),
            (None, CmpOp::Gt, Some(by)) => (by, true, left),
            _ => return None,
        };
        let most = match &most.kind {
            ExprKind::Literal(most) => {
                let most = most.as_i64()?;
                Expr::int(most.saturating_sub(i64::from(is_below)))
            }
            // One row more than there may be where it is below, which the filter lets go.
            ExprKind::Parameter(_) => (**most).clone(),
            _ => return None,
        };
        Some(FirstRows { by, most })
    })
}

/// Whether `function` makes the same of a row whichever rows come after its peers.
fn looks_back(function: &WindowFunction) -> bool {
    match function {
        WindowFunction::RowNumber | WindowFunction::Rank | WindowFunction::DenseRank => true,
        WindowFunction::Lag { offset, .. } => offset.as_ref().is_none_or(|offset| {
            matches!(&offset.kind, ExprKind::Literal(by) if by.as_i64().is_some_and(|by| by >= 0))
        }),
        WindowFunction::PercentRank
        | WindowFunction::CumeDist
        | WindowFunction::Ntile(_)
        | WindowFunction::Lead { .. }
        | WindowFunction::FirstValue(_)
        | WindowFunction::LastValue(_)
        | WindowFunction::NthValue { .. }
        | WindowFunction::Aggregate(_) => false,
    }
}
