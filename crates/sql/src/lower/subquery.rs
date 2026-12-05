//! Subqueries in expressions, lowered to GQL inline calls.
//!
//! GQL plans no subquery inside an expression, so each one becomes a `CALL { … }` placed before
//! the statement that reads it, and the expression reads the variables the call returns. The
//! call sees every variable bound before it, which is how a correlated subquery reads the
//! enclosing query's rows; its own tables bind variables of their own
//! ([`Naming::Fresh`]), so they never meet the enclosing query's.
//!
//! - `EXISTS (SELECT … FROM … WHERE …)` counts at most one matching row: `CALL { MATCH … LIMIT
//!   1 RETURN count(*) AS __qN }`, read as `__qN > 0`.
//! - `value IN (SELECT item …)` as a condition that only needs to hold (a `WHERE` conjunct)
//!   is the same with `item = value` added to the subquery's `WHERE`, where an index can serve it.
//! - Anywhere else, `value [NOT] IN (SELECT item …)` keeps SQL's three values: the call counts
//!   the rows, the rows whose item equals `value` and the rows whose item is null.
//! - `(SELECT item …)` must return at most one row by its form (an aggregate without
//!   `GROUP BY`, or `LIMIT 1`): `OPTIONAL CALL { … RETURN item AS __qN }`, null without a row.

use std::cell::{Cell, RefCell};

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, CmpOp, CompositeQueryExpr, Expr, ExprKind, InlineProcedureCall,
    InlineProcedureScope, LimitClause, ResultStatement, ReturnBody, ReturnItem, ReturnStatement,
    SetQuantifier, SimpleQueryStatement, WhenClause,
};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;

use super::expr::{Scope, compare, is_aggregate};
use super::table::Naming;
use super::{Extra, From, Nest, linear, query_in, return_item};
use crate::error::{Construct, SqlError};
use crate::syntax::ast as sql;

/// The subqueries of one part of a query, lowered into the calls that come before it.
pub(crate) struct Subqueries<'a> {
    /// The schema the subqueries' tables are read with.
    schema: &'a dyn PropertySchema,
    /// The number the next subquery of the statement takes.
    next: &'a Cell<usize>,
    /// The calls, in the order their subqueries were read.
    calls: RefCell<Vec<SimpleQueryStatement>>,
}

/// Whether a call's rows must exist for the enclosing row to stay.
#[derive(Clone, Copy)]
enum Rows {
    /// The call always returns one row (it aggregates without grouping).
    One,
    /// The call returns at most one row; without one, its variables are null.
    AtMostOne,
}

/// What a filtering subquery reads besides its rows.
enum Reads {
    /// Only whether rows exist (`EXISTS`).
    Rows,
    /// Its one item, returned lowered (`IN` with three values).
    Item,
    /// Whether its one item equals the value (`IN` as a semi-join).
    Member(Expr),
}

impl<'a> Subqueries<'a> {
    /// No subqueries yet, for tables read with `schema`, numbered from `next`.
    pub(crate) fn new(schema: &'a dyn PropertySchema, next: &'a Cell<usize>) -> Self {
        Self {
            schema,
            next,
            calls: RefCell::new(Vec::new()),
        }
    }

    /// The calls, in order.
    pub(crate) fn into_calls(self) -> Vec<SimpleQueryStatement> {
        self.calls.into_inner()
    }

    /// `EXISTS (query)`, inside `outer`.
    pub(crate) fn exists(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        self.any_row(query, outer, Reads::Rows)
    }

    /// `value IN (query)` as a condition that only needs to hold, inside `outer`.
    pub(crate) fn semi_join(
        &self,
        value: Expr,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        self.any_row(query, outer, Reads::Member(value))
    }

    /// `value [NOT] IN (query)`, inside `outer`, with SQL's three values: true when a row's
    /// item equals `value`, else false when there are no rows, else unknown when `value` or an
    /// item is null, else false.
    pub(crate) fn in_query(
        &self,
        value: Expr,
        query: &sql::Query,
        negation: sql::Negation,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        let n = self.take();
        let (parts, item) = self.filtered(query, outer, n, Reads::Item)?;
        let item = item.ok_or_else(|| SqlError::unsupported(Construct::Subquery, query.at))?;
        let [rows, hits, nulls] = [
            format!("__q{n}_rows"),
            format!("__q{n}"),
            format!("__q{n}_nulls"),
        ];
        let counted = |condition: Expr| {
            count(Some(Expr::new(ExprKind::CaseSearched {
                when_clauses: vec![when(condition, literal(Value::Int64(1)))],
                else_clause: None,
            })))
        };
        let items = vec![
            return_item(count(None), rows.clone()),
            return_item(
                counted(compare(item.clone(), CmpOp::Eq, value.clone())),
                hits.clone(),
            ),
            return_item(
                counted(Expr::new(ExprKind::IsNull(Box::new(item)))),
                nulls.clone(),
            ),
        ];
        self.call(parts, items, Rows::One);
        let unknown = Expr::new(ExprKind::Or(
            Box::new(Expr::new(ExprKind::IsNull(Box::new(value)))),
            Box::new(positive(nulls)),
        ));
        let truth = ExprKind::CaseSearched {
            when_clauses: vec![
                when(positive(hits), literal(Value::Bool(true))),
                when(
                    compare(variable(rows), CmpOp::Eq, literal(Value::Int64(0))),
                    literal(Value::Bool(false)),
                ),
                when(unknown, literal(Value::Null)),
            ],
            else_clause: Some(Box::new(literal(Value::Bool(false)))),
        };
        Ok(match negation {
            sql::Negation::Plain => truth,
            sql::Negation::Negated => ExprKind::Not(Box::new(Expr::new(ExprKind::Paren(
                Box::new(Expr::new(truth)),
            )))),
        })
    }

    /// `(query)` as one value, inside `outer`; null when it returns no row.
    pub(crate) fn scalar(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        let [sql::SelectItem::Expr { expr: item, .. }] = query.items.as_slice() else {
            return Err(SqlError::unsupported(Construct::Subquery, query.at));
        };
        let aggregates = query.group_by.is_empty()
            && item.any(&|expr| {
                matches!(&expr.kind, sql::ExprKind::Function(function) if is_aggregate(&function.name))
            });
        let at_most_one = matches!(
            query.limit.as_ref().map(|limit| &limit.kind),
            Some(sql::ExprKind::Literal(Value::Int64(0 | 1)))
        );
        if !aggregates && !at_most_one {
            return Err(SqlError::unsupported(Construct::Subquery, query.at));
        }
        let n = self.take();
        let name = format!("__q{n}");
        let body = query_in(query, self.nest(&outer, n), Some(name.clone()))?;
        self.push(body, Rows::AtMostOne);
        Ok(ExprKind::Variable(name))
    }

    /// Whether `query` has a row, reading `reads`: `__qN > 0` over a call that counts at most
    /// one of its rows.
    fn any_row(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        reads: Reads,
    ) -> Result<ExprKind, SqlError> {
        let n = self.take();
        let (mut parts, _) = self.filtered(query, outer, n, reads)?;
        parts.push(SimpleQueryStatement::Limit(LimitClause {
            span: Span::DUMMY,
            count: literal(Value::Int64(1)),
        }));
        let found = format!("__q{n}");
        self.call(
            parts,
            vec![return_item(count(None), found.clone())],
            Rows::One,
        );
        Ok(positive(found).kind)
    }

    /// The statements that bind the rows of `query`, subquery `n` inside `outer`, that its
    /// `WHERE` accepts, and its item lowered when `reads` asks for it.
    ///
    /// Only `SELECT … FROM … WHERE …` is read: grouping, `LIMIT` and `OFFSET` change which rows
    /// a filtering subquery has, so they are refused.
    fn filtered(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        n: usize,
        reads: Reads,
    ) -> Result<(Vec<SimpleQueryStatement>, Option<Expr>), SqlError> {
        let grouped = !query.group_by.is_empty()
            || query.having.is_some()
            || query.items.iter().any(|item| match item {
                sql::SelectItem::Expr { expr, .. } => expr.any(&|expr| {
                    matches!(&expr.kind, sql::ExprKind::Function(function) if is_aggregate(&function.name))
                }),
                sql::SelectItem::Star | sql::SelectItem::TableStar(_) => false,
            });
        if grouped || query.limit.is_some() || query.offset.is_some() {
            return Err(SqlError::unsupported(Construct::Subquery, query.at));
        }
        let nest = self.nest(&outer, n);
        let from = From::lower(&query.from, nest)?;
        let single = match query.items.as_slice() {
            [sql::SelectItem::Expr { expr, .. }] => Some(expr),
            _ => None,
        };
        let refused = || SqlError::unsupported(Construct::Subquery, query.at);
        let scope = Scope::nested(&from.tables, Some(&outer));
        let (item, extra) = match reads {
            Reads::Rows => (None, None),
            Reads::Item => (Some(scope.expr(single.ok_or_else(refused)?)?), None),
            Reads::Member(value) => {
                let reads = single.ok_or_else(refused)?;
                let condition = compare(scope.expr(reads)?, CmpOp::Eq, value);
                (None, Some(Extra { reads, condition }))
            }
        };
        let parts = from.into_parts(query, nest, Vec::new(), extra)?;
        Ok((parts, item))
    }

    /// Where subquery `n` inside `outer` is lowered.
    fn nest<'n>(&'n self, outer: &'n Scope<'n>, n: usize) -> Nest<'n> {
        Nest {
            schema: self.schema,
            next: self.next,
            outer: Some(outer),
            naming: Naming::Fresh(n),
        }
    }

    /// The number of the next subquery.
    fn take(&self) -> usize {
        let n = self.next.get();
        self.next.set(n.saturating_add(1));
        n
    }

    /// Adds the call that runs `parts` and returns `items`.
    fn call(&self, parts: Vec<SimpleQueryStatement>, items: Vec<ReturnItem>, rows: Rows) {
        let result = ResultStatement::Return(Box::new(ReturnStatement {
            span: Span::DUMMY,
            set_quantifier: SetQuantifier::None,
            body: ReturnBody::Items {
                items,
                group_by: None,
                having: None,
                order_by: None,
                limit: None,
                offset: None,
            },
        }));
        self.push(linear(parts, Some(result)), rows);
    }

    /// Adds the call of `body`.
    fn push(&self, body: CompositeQueryExpr, rows: Rows) {
        self.calls
            .borrow_mut()
            .push(SimpleQueryStatement::InlineProcedureCall(
                InlineProcedureCall {
                    span: Span::DUMMY,
                    optional: matches!(rows, Rows::AtMostOne),
                    use_graph: None,
                    scope: InlineProcedureScope::ImplicitAll,
                    body: Box::new(body),
                },
            ));
    }
}

/// `count(*)`, or `count(expr)`.
fn count(expr: Option<Expr>) -> Expr {
    Expr::new(ExprKind::Aggregate {
        func: if expr.is_some() {
            AggregateFunc::Count
        } else {
            AggregateFunc::CountStar
        },
        expr: expr.map(Box::new),
        expr2: None,
        distinct: false,
        order_by: None,
        filter: None,
    })
}

/// `name > 0`.
fn positive(name: String) -> Expr {
    compare(variable(name), CmpOp::Gt, literal(Value::Int64(0)))
}

/// `WHEN condition THEN result`.
fn when(condition: Expr, result: Expr) -> WhenClause {
    WhenClause {
        span: Span::DUMMY,
        condition,
        result,
    }
}

/// The literal `value`.
fn literal(value: Value) -> Expr {
    Expr::new(ExprKind::Literal(value))
}

/// The variable `name`.
fn variable(name: String) -> Expr {
    Expr::new(ExprKind::Variable(name))
}
