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
//! - `(SELECT item …)` that returns at most one row by its form (an aggregate without
//!   `GROUP BY`, or `LIMIT 1`) is `OPTIONAL CALL { … RETURN item AS __qN }`, null without a row.
//!   Of any other, all rows are collected, and the only one of them is read.
//! - `ARRAY(SELECT item …)` collects them.

use std::cell::{Cell, RefCell};

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, CmpOp, CompositeQueryExpr, Expr, ExprKind, LimitClause, ReturnItem,
    SimpleQueryStatement, WhenClause,
};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;

use super::expr::{Scope, compare};
use super::function::{call, gives_rows, is_aggregate};
use super::recursive::Around;
use super::table::{Naming, Presence};
use super::tally::Tally;
use super::{Called, Extra, From, Nest, derived, linear, query_in, return_item, returning_items};
use crate::error::{Construct, Location, Misrecursion, SqlError};
use crate::syntax::ast as sql;

/// The subqueries of one part of a query, lowered into the calls that come before it.
pub(crate) struct Subqueries<'a> {
    /// The schema the subqueries' tables are read with.
    schema: &'a dyn PropertySchema,
    /// What is counted of the whole statement.
    tally: &'a Tally,
    /// The calls, in the order their subqueries were read.
    calls: RefCell<Vec<SimpleQueryStatement>>,
    /// The arrays that a select list gives a row for each entry of, side by side: `None` where a
    /// function may not give rows.
    arrays: Option<RefCell<Vec<Expr>>>,
    /// The number of those rows, once there are any.
    rows: Cell<Option<usize>>,
    /// The tables that are bound where the calls are made, if not all are that an expression
    /// reads.
    within: Option<Scope<'a>>,
    /// The recursive queries they are a part of.
    around: Around<'a>,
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
    /// No subqueries yet, of a query lowered where `nest` says.
    pub(super) fn new(nest: Nest<'a>) -> Self {
        Self {
            schema: nest.schema,
            tally: nest.tally,
            around: Around::Past(Misrecursion::Subquery, nest.around),
            calls: RefCell::new(Vec::new()),
            arrays: None,
            rows: Cell::new(None),
            within: None,
        }
    }

    /// The same for a select list, where a function may give several rows.
    pub(super) fn selecting(nest: Nest<'a>) -> Self {
        Self {
            arrays: Some(RefCell::new(Vec::new())),
            ..Self::new(nest)
        }
    }

    /// The same for a condition on a table that is bound after the calls, which can read those
    /// `before` it only.
    pub(crate) fn joining<'n>(&'n self, before: Scope<'n>) -> Subqueries<'n> {
        Subqueries {
            schema: self.schema,
            tally: self.tally,
            calls: RefCell::new(Vec::new()),
            arrays: None,
            rows: Cell::new(None),
            within: Some(before),
            around: Around::Past(Misrecursion::Subquery, &self.around),
        }
    }

    /// The calls, in order, and then the rows of the functions that give several.
    pub(crate) fn into_calls(self) -> Vec<SimpleQueryStatement> {
        let mut calls = self.calls.into_inner();
        if let Some(n) = self.rows.get() {
            let arrays = self.arrays.map(RefCell::into_inner).unwrap_or_default();
            calls.extend(derived::bound(n, arrays));
        }
        calls
    }

    /// Whether a function gives several rows.
    pub(crate) const fn has_rows(&self) -> bool {
        self.rows.get().is_some()
    }

    /// The entry of `array` in each of the rows that it gives, beside those of the others: NULL
    /// past its end.
    pub(crate) fn row(&self, array: Expr, at: Location) -> Result<ExprKind, SqlError> {
        let Some(arrays) = &self.arrays else {
            return Err(SqlError::unsupported(Construct::Function, at));
        };
        let n = self.rows.get().unwrap_or_else(|| self.tally.take());
        self.rows.set(Some(n));
        let mut arrays = arrays.borrow_mut();
        let place = arrays.len();
        arrays.push(array);
        Ok(ExprKind::Variable(derived::bound_as(n, place)))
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
        if self.within.is_some() {
            // The value may be one of a table that the call comes before.
            return Err(SqlError::unsupported(Construct::Subquery, query.at));
        }
        let n = self.tally.take();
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
    ///
    /// Where nothing says that it returns but one at most, all are collected, two of them being
    /// enough to tell that it does not.
    pub(crate) fn scalar(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        let is_whole = query.group_by.is_empty()
            && query.items.iter().any(|item| match item {
                sql::SelectItem::Expr { expr, .. } => expr.any(&is_aggregated),
                sql::SelectItem::Star | sql::SelectItem::TableStar(_) => false,
            });
        let limit = query.limit.as_ref().map(|limit| &limit.kind);
        let is_limited = matches!(limit, Some(sql::ExprKind::Literal(Value::Int64(0 | 1))));
        let n = self.tally.take();
        let name = format!("__q{n}");
        if is_whole || is_limited {
            let (body, _) = query_in(query, self.nest(&outer, n), Called::Single(name.clone()))?;
            self.push(body, Rows::AtMostOne);
            return Ok(ExprKind::Variable(name));
        }
        let mut all = self.collected(query, &outer, n)?;
        if limit.is_none() {
            all.push(SimpleQueryStatement::Limit(LimitClause {
                span: Span::DUMMY,
                count: literal(Value::Int64(2)),
            }));
        }
        self.collect(all, n);
        Ok(call(PostgresFunction::Only.name(), vec![variable(name)]))
    }

    /// `ARRAY(query)`: the values of all its rows, in their order.
    pub(crate) fn array(&self, query: &sql::Query, outer: Scope<'_>) -> Result<ExprKind, SqlError> {
        let n = self.tally.take();
        let all = self.collected(query, &outer, n)?;
        self.collect(all, n);
        let none = Expr::new(ExprKind::ListLiteral(Vec::new()));
        Ok(ExprKind::Coalesce(vec![variable(format!("__q{n}")), none]))
    }

    /// The statements that bind `__qN_0` to the value of each row of `query`, subquery `n`.
    fn collected(
        &self,
        query: &sql::Query,
        outer: &Scope<'_>,
        n: usize,
    ) -> Result<Vec<SimpleQueryStatement>, SqlError> {
        let called = Called::Single(format!("__q{n}_0"));
        let (body, _) = query_in(query, self.nest(outer, n), called)?;
        Ok(vec![super::call(body, Presence::Required)])
    }

    /// Adds the call that collects what `rows` bind `__qN_0` to.
    fn collect(&self, rows: Vec<SimpleQueryStatement>, n: usize) {
        let one = Expr::new(ExprKind::ListLiteral(vec![variable(format!("__q{n}_0"))]));
        let all = Expr::new(ExprKind::Aggregate {
            func: AggregateFunc::Collect,
            expr: Some(Box::new(one)),
            expr2: None,
            distinct: false,
            order_by: None,
            filter: None,
        });
        let all = Expr::new(call(PostgresFunction::Gathered.name(), vec![all]));
        self.call(rows, vec![return_item(all, format!("__q{n}"))], Rows::One);
    }

    /// Whether `query` has a row, reading `reads`: `__qN > 0` over a call that counts at most
    /// one of its rows.
    fn any_row(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        reads: Reads,
    ) -> Result<ExprKind, SqlError> {
        let n = self.tally.take();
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
    /// What is more than `SELECT … FROM … WHERE …`, such as one with `GROUP BY`, `LIMIT` or
    /// `UNION`, is called as a whole, and its rows are filtered then.
    fn filtered(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        n: usize,
        reads: Reads,
    ) -> Result<(Vec<SimpleQueryStatement>, Option<Expr>), SqlError> {
        if !is_plain(query) {
            return self.called(query, &outer, n, reads);
        }
        let nest = self.nest(&outer, n);
        let from = From::lower(query, nest)?;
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

    /// The same of a query that is called as a whole.
    fn called(
        &self,
        query: &sql::Query,
        outer: &Scope<'_>,
        n: usize,
        reads: Reads,
    ) -> Result<(Vec<SimpleQueryStatement>, Option<Expr>), SqlError> {
        let prefix = format!("__q{n}_");
        let nest = self.nest(outer, n);
        let (body, columns) = query_in(query, nest, Called::Numbered(prefix.clone()))?;
        let mut parts = vec![super::call(body, Presence::Required)];
        let only = || match columns.as_slice() {
            [_] => Ok(variable(format!("{prefix}0"))),
            _ => Err(SqlError::unsupported(Construct::Subquery, query.at)),
        };
        let item = match reads {
            Reads::Rows => None,
            Reads::Item => Some(only()?),
            Reads::Member(value) => {
                let is_it = compare(only()?, CmpOp::Eq, value);
                parts.push(super::filter_statement(is_it));
                None
            }
        };
        Ok((parts, item))
    }

    /// Where subquery `n` inside `outer` is lowered.
    fn nest<'n>(&'n self, outer: &'n Scope<'n>, n: usize) -> Nest<'n> {
        Nest {
            schema: self.schema,
            tally: self.tally,
            outer: Some(self.within.as_ref().unwrap_or(outer)),
            naming: Naming::Fresh(n),
            around: &self.around,
        }
    }

    /// Adds the call that runs `parts` and returns `items`.
    fn call(&self, parts: Vec<SimpleQueryStatement>, items: Vec<ReturnItem>, rows: Rows) {
        self.push(linear(parts, Some(returning_items(items))), rows);
    }

    /// Adds the call of `body`.
    fn push(&self, body: CompositeQueryExpr, rows: Rows) {
        let presence = match rows {
            Rows::One => Presence::Required,
            Rows::AtMostOne => Presence::Optional,
        };
        self.calls.borrow_mut().push(super::call(body, presence));
    }
}

/// Whether `expr` calls an aggregate.
pub(super) fn is_aggregated(expr: &sql::Expr) -> bool {
    matches!(&expr.kind, sql::ExprKind::Function(function) if is_aggregate(&function.name))
}

/// Whether `query` is `SELECT … FROM … WHERE …` and no more, each row of which is one of its
/// tables.
fn is_plain(query: &sql::Query) -> bool {
    let is_of_a_row = |item: &sql::SelectItem| match item {
        sql::SelectItem::Expr { expr, .. } => {
            let is_window = |expr: &sql::Expr| matches!(expr.kind, sql::ExprKind::Over(_));
            !expr.any(&|expr| is_aggregated(expr) || gives_rows(expr) || is_window(expr))
        }
        sql::SelectItem::Star | sql::SelectItem::TableStar(_) => false,
    };
    query.group_by.is_empty()
        && query.having.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
        && query.items.iter().all(is_of_a_row)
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
