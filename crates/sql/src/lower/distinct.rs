//! `DISTINCT ON`: the first row of each of several groups.

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, Expr, ExprKind, GroupByClause, OrderByClause, ResultStatement, ReturnBody,
    ReturnItem, ReturnStatement, SetQuantifier, SimpleQueryStatement,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::function::call;
use super::table::Presence;
use super::{linear, return_item, variable};

/// The call that gives the first of the rows of `parts` for each value of `keys`, by the order
/// that they are returned in; as one record of number `n`, that `items` and `order_by` read from
/// then on.
///
/// The rows of a group are collected and all but the first let go.
pub(super) fn first_of_each(
    parts: Vec<SimpleQueryStatement>,
    keys: Vec<Expr>,
    (items, order_by): (&mut [ReturnItem], Option<&mut OrderByClause>),
    n: usize,
) -> SimpleQueryStatement {
    let row = format!("__f{n}");
    let mut fields = Vec::new();
    let mut keep = |value: Expr| {
        let field = format!("f{}", fields.len());
        fields.push((field.clone(), value));
        Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(row.clone())),
            property: field,
        })
    };
    let mut sorted = None;
    if let Some(order_by) = order_by {
        let mut within = order_by.clone();
        for (key, within) in order_by.items.iter_mut().zip(&mut within.items) {
            let mut named = items.iter();
            let item = named.find(|item| is_named(item, &key.expr));
            if let Some(item) = item {
                within.expr = item.expr.clone();
            } else {
                key.expr = keep(within.expr.clone());
            }
        }
        sorted = Some(within);
    }
    for item in items {
        let value = std::mem::replace(&mut item.expr, Expr::new(ExprKind::Literal(Value::Null)));
        item.expr = keep(value);
    }
    let all = Expr::new(ExprKind::Aggregate {
        func: AggregateFunc::Collect,
        expr: Some(Box::new(Expr::new(ExprKind::RecordLiteral(fields)))),
        expr2: None,
        distinct: false,
        order_by: sorted,
        filter: None,
    });
    let first = Expr::new(ExprKind::Literal(Value::Int64(1)));
    let first = Expr::new(call(PostgresFunction::Element.name(), vec![all, first]));
    let result = ReturnStatement {
        span: Span::DUMMY,
        set_quantifier: SetQuantifier::None,
        body: ReturnBody::Items {
            items: vec![return_item(first, row)],
            group_by: Some(GroupByClause {
                sets: Vec::new(),
                span: Span::DUMMY,
                items: keys,
            }),
            having: None,
            order_by: None,
            limit: None,
            offset: None,
        },
    };
    let body = linear(parts, Some(ResultStatement::Return(Box::new(result))));
    super::call(body, Presence::Required)
}

/// Whether `key` is the name of `item`.
fn is_named(item: &ReturnItem, key: &Expr) -> bool {
    matches!(&key.kind, ExprKind::Variable(name) if item.alias.as_ref() == Some(name))
}
