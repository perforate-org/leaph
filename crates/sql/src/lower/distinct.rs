//! The first row of each of several groups, as `DISTINCT ON` keeps it.

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, Expr, ExprKind, GroupByClause, OrderByClause, ReturnItem, SimpleQueryStatement,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;

use super::function::call;
use super::{return_item, variable};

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
    let mut firsts = Firsts::of(n);
    let mut sorted = None;
    if let Some(order_by) = order_by {
        let mut within = order_by.clone();
        for (key, within) in order_by.items.iter_mut().zip(&mut within.items) {
            let mut named = items.iter();
            let item = named.find(|item| is_named(item, &key.expr));
            if let Some(item) = item {
                within.expr = item.expr.clone();
            } else {
                key.expr = firsts.keep(within.expr.clone());
            }
        }
        sorted = Some(within);
    }
    for item in items {
        let value = std::mem::replace(&mut item.expr, Expr::new(ExprKind::Literal(Value::Null)));
        item.expr = firsts.keep(value);
    }
    let first = firsts.into_item(sorted);
    super::groups_of(parts, vec![first], (Some(grouped_by(keys)), None))
}

/// What is read of the first of the rows of each group: one record of number `n`.
pub(super) struct Firsts {
    /// The variable of the record.
    row: String,
    /// Its fields.
    fields: Vec<(String, Expr)>,
}

impl Firsts {
    /// Nothing yet.
    pub(super) fn of(n: usize) -> Self {
        Self {
            row: format!("__f{n}"),
            fields: Vec::new(),
        }
    }

    /// `value` as it is read of the first row.
    pub(super) fn keep(&mut self, value: Expr) -> Expr {
        let field = format!("f{}", self.fields.len());
        self.fields.push((field.clone(), value));
        Expr::new(ExprKind::PropertyAccess {
            expr: Box::new(variable(self.row.clone())),
            property: field,
        })
    }

    /// The call that gives the first of the rows of `parts` for each value of `key`, which it binds
    /// to `name`.
    pub(super) fn into_call(
        self,
        parts: Vec<SimpleQueryStatement>,
        key: Expr,
        name: &str,
    ) -> SimpleQueryStatement {
        let mut items = vec![return_item(key.clone(), name.to_owned())];
        if !self.fields.is_empty() {
            items.push(self.into_item(None));
        }
        super::groups_of(parts, items, (Some(grouped_by(vec![key])), None))
    }

    /// The record of the first row of a group that is `sorted` so.
    fn into_item(self, sorted: Option<OrderByClause>) -> ReturnItem {
        let all = Expr::new(ExprKind::Aggregate {
            func: AggregateFunc::Collect,
            expr: Some(Box::new(Expr::new(ExprKind::RecordLiteral(self.fields)))),
            expr2: None,
            distinct: false,
            order_by: sorted,
            filter: None,
        });
        let first = Expr::new(ExprKind::Literal(Value::Int64(1)));
        let first = Expr::new(call(PostgresFunction::Element.name(), vec![all, first]));
        return_item(first, self.row)
    }
}

/// `GROUP BY keys`
const fn grouped_by(keys: Vec<Expr>) -> GroupByClause {
    GroupByClause {
        sets: Vec::new(),
        span: Span::DUMMY,
        items: keys,
    }
}

/// Whether `key` is the name of `item`.
fn is_named(item: &ReturnItem, key: &Expr) -> bool {
    matches!(&key.kind, ExprKind::Variable(name) if item.alias.as_ref() == Some(name))
}
