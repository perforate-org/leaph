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
//!   the rows whose item equals `value` and those of which that is unknown.
//! - `value op ANY (SELECT …)` is the same with another comparison, `value op ALL (SELECT …)` that
//!   the contrary holds of none, and `(a, b) IN (SELECT c, d …)` the same of several values.
//! - `(SELECT item …)` that returns at most one row by its form (an aggregate without
//!   `GROUP BY`, one of no table, or `LIMIT 1`) is `OPTIONAL CALL { … RETURN item AS __qN }`, null without a row.
//!   Of any other, all rows are collected, and the only one of them is read.
//! - `ARRAY(SELECT item …)` collects them.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;

use leaph_gql::Value;
use leaph_gql::ast::{
    AggregateFunc, CmpOp, CompositeQueryExpr, Expr, ExprKind, LetBinding, LetStatement,
    LimitClause, ReturnItem, SimpleQueryStatement, WhenClause,
};
use leaph_gql::postgres::{Drawn, PostgresFunction};
use leaph_gql::token::Span;
use leaph_gql::type_check::PropertySchema;

use super::aside::Held;
use super::expr::{Scope, compare};
use super::fresh;
use super::from::{Extra, From};
use super::function::{call, gives_rows, is_aggregate};
use super::recursive::Around;
use super::shown::Look;
use super::table::{Naming, Presence};
use super::tally::Tally;
use super::tuple::Sought;
use super::{
    Called, Kind, Nest, Queried, derived, linear, query_in, return_item, returning_items, told,
};
use crate::error::{Amiss, Construct, Location, Misrecursion, SqlError};
use crate::syntax::ast as sql;

/// The subqueries of one part of a query, lowered into the calls that come before it.
pub(crate) struct Subqueries<'a> {
    /// The schema the subqueries' tables are read with.
    schema: &'a dyn PropertySchema,
    /// What is counted of the whole statement.
    tally: &'a Tally,
    /// The calls, in the order their subqueries were read.
    calls: RefCell<Vec<SimpleQueryStatement>>,
    /// The calls that give each row a value nobody can tell before.
    draws: RefCell<Vec<SimpleQueryStatement>>,
    /// The arrays that a select list gives a row for each entry of, side by side: `None` where a
    /// function may not give rows.
    arrays: Option<RefCell<Vec<Expr>>>,
    /// The numbers that they have taken.
    numbers: RefCell<Vec<usize>>,
    /// The number of those rows, once there are any.
    rows: Cell<Option<usize>>,
    /// The recursive queries they are a part of.
    around: Around<'a>,
    /// What the changes returned that `WITH` names.
    asides: &'a [Held],
    /// The rows of the `MERGE` of which they are a part.
    merged: Option<&'a Held>,
}

/// Whether a call's rows must exist for the enclosing row to stay.
#[derive(Clone, Copy)]
enum Rows {
    /// The call always returns one row (it aggregates without grouping).
    One,
    /// The call returns at most one row; without one, its variables are null.
    AtMostOne,
}

/// What a subquery that gives rows as values gives for each.
#[derive(Clone, Copy)]
pub(super) enum Given {
    /// Its text.
    Values,
    /// The object of its columns.
    Documents,
}

impl Given {
    /// How the only column of the subquery is called: `name`.
    const fn called(self, name: String) -> Called {
        match self {
            Self::Values => Called::Single(name),
            Self::Documents => Called::Document(name),
        }
    }
}

/// How the only row of a subquery is given.
enum Only {
    /// By a call that binds what it has.
    Bound,
    /// By these statements, which bind it and may bind another.
    Collected(Vec<SimpleQueryStatement>),
}

/// What a filtering subquery reads besides its rows.
enum Reads {
    /// Only whether rows exist (`EXISTS`).
    Rows,
    /// So many items, returned lowered (`IN` with three values).
    Items(usize),
    /// Whether it is what is looked for (`IN` as a semi-join).
    Member(Sought),
}

impl<'a> Subqueries<'a> {
    /// No subqueries yet, of a query lowered where `nest` says.
    pub(super) fn new(nest: Nest<'a>) -> Self {
        Self {
            schema: nest.schema,
            tally: nest.tally,
            around: Around::Past(Misrecursion::Subquery, nest.around),
            asides: nest.asides,
            merged: nest.merged,
            calls: RefCell::new(Vec::new()),
            draws: RefCell::new(Vec::new()),
            arrays: None,
            numbers: RefCell::new(Vec::new()),
            rows: Cell::new(None),
        }
    }

    /// The same for a select list, where a function may give several rows.
    pub(super) fn selecting(nest: Nest<'a>) -> Self {
        Self {
            arrays: Some(RefCell::new(Vec::new())),
            ..Self::new(nest)
        }
    }

    /// None, for the calls of a condition that come before those of the others.
    pub(super) const fn apart(&self) -> Self {
        Self {
            schema: self.schema,
            tally: self.tally,
            around: self.around,
            asides: self.asides,
            merged: self.merged,
            calls: RefCell::new(Vec::new()),
            draws: RefCell::new(Vec::new()),
            arrays: None,
            numbers: RefCell::new(Vec::new()),
            rows: Cell::new(None),
        }
    }

    /// Counts an expression that is lowered `at`, of the whole statement.
    pub(super) fn count(&self, at: Location) -> Result<(), SqlError> {
        self.tally.count(at)
    }

    /// Notes that one of these makes a value of all rows of the query that is `at`.
    pub(super) fn make_whole(&self, at: Location) {
        self.tally.make_whole(at);
    }

    /// The calls, in order, and then the rows of the functions that give several, to each of which
    /// what is drawn is its own.
    pub(crate) fn into_calls(self) -> Vec<SimpleQueryStatement> {
        let mut calls = self.calls.into_inner();
        let mut draws = self.draws.into_inner();
        let Some(n) = self.rows.get() else {
            // The calls may ask for what is drawn.
            draws.append(&mut calls);
            return draws;
        };
        let arrays = self.arrays.map(RefCell::into_inner).unwrap_or_default();
        calls.extend(derived::bound(n, arrays));
        calls.append(&mut draws);
        calls
    }

    /// The same, where it is written. The system has none to give, but for what a sequence came to.
    pub(super) fn drawn(&self, drawn: Drawn, args: Vec<Expr>) -> Result<ExprKind, SqlError> {
        if drawn != Drawn::Last {
            self.tally.read_own()?;
        }
        Ok(self.draw(drawn, args))
    }

    /// A value for each row that `drawn` gives by `args`.
    pub(super) fn draw(&self, drawn: Drawn, args: Vec<Expr>) -> ExprKind {
        let value = format!("__q{}", self.take());
        let reads = args.iter().any(|arg| super::window::reads(arg, &|_| true));
        let draw = fresh::draw(drawn, args, value.clone());
        // What it reads may be of a call before.
        let place = if reads { &self.calls } else { &self.draws };
        place.borrow_mut().push(draw);
        ExprKind::Variable(value)
    }

    /// What the names begin with of what the next binds.
    pub(super) fn name(&self) -> String {
        format!("__q{}_", self.take())
    }

    /// Adds `binding` to what is there before the row that reads it.
    pub(super) fn bind(&self, binding: LetBinding) {
        self.ask(SimpleQueryStatement::Let(LetStatement {
            span: Span::DUMMY,
            bindings: vec![binding],
        }));
    }

    /// The number of the next.
    fn take(&self) -> usize {
        let n = self.tally.take();
        self.numbers.borrow_mut().push(n);
        n
    }

    /// Whether one of the calls binds the variable called `name`.
    pub(super) fn binds(&self, name: &str) -> bool {
        let Some(number) = name.strip_prefix("__q") else {
            return false;
        };
        let number = number.split('_').next().unwrap_or_default();
        let numbers = self.numbers.borrow();
        numbers.iter().any(|own| own.to_string() == number)
    }

    /// Whether there are none.
    pub(super) fn is_empty(&self) -> bool {
        self.calls.borrow().is_empty() && self.draws.borrow().is_empty()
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
        let n = self.rows.get().unwrap_or_else(|| self.take());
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

    /// Whether `query` has a row that is `sought`, as a condition that only needs to hold, inside
    /// `outer`.
    pub(crate) fn semi_join(
        &self,
        sought: Sought,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        self.any_row(query, outer, Reads::Member(sought))
    }

    /// Whether `query` has a row that is `sought`, or not, inside `outer`, with SQL's three values:
    /// true when there is one, else unknown when it is of any row, else false.
    pub(crate) fn in_query(
        &self,
        sought: &Sought,
        query: &sql::Query,
        negation: sql::Negation,
        outer: Scope<'_>,
    ) -> Result<ExprKind, SqlError> {
        let n = self.take();
        let (parts, items) = self.filtered(query, outer, n, Reads::Items(sought.width()))?;
        let is_met = sought.is_met_by(items);
        let [hits, unknown] = [format!("__q{n}"), format!("__q{n}_unknown")];
        let counted = |condition: Expr| {
            count(Some(Expr::new(ExprKind::CaseSearched {
                when_clauses: vec![when(condition, literal(Value::Int64(1)))],
                else_clause: None,
            })))
        };
        let whole = Box::new(is_met.clone());
        let items = vec![
            return_item(counted(is_met), hits.clone()),
            return_item(counted(Expr::new(ExprKind::IsNull(whole))), unknown.clone()),
        ];
        self.call(parts, items, Rows::One);
        let truth = ExprKind::CaseSearched {
            when_clauses: vec![
                when(positive(hits), literal(Value::Bool(true))),
                when(positive(unknown), literal(Value::Null)),
            ],
            else_clause: Some(Box::new(literal(Value::Bool(false)))),
        };
        Ok(match negation {
            sql::Negation::Plain => truth,
            sql::Negation::Negated => ExprKind::Not(Box::new(Expr::new(truth))),
        })
    }

    /// `(query)` as one value, inside `outer`; null when it returns no row.
    pub(crate) fn scalar(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        given: Given,
    ) -> Result<ExprKind, SqlError> {
        let named = |n| given.called(format!("__q{n}_0"));
        let (n, bound, _) = self.only(query, &outer, named)?;
        let value = format!("__q{n}_0");
        Ok(match bound {
            Only::Bound => ExprKind::Variable(value),
            Only::Collected(rows) => {
                self.collect(rows, n, variable(value));
                call(
                    PostgresFunction::Only.name(),
                    vec![variable(format!("__q{n}"))],
                )
            }
        })
    }

    /// The `width` values of the only row of `query`, inside `outer`; null when it returns none.
    pub(super) fn only_row(
        &self,
        query: &sql::Query,
        width: usize,
        outer: Scope<'_>,
    ) -> Result<Vec<Expr>, SqlError> {
        let row = self.looked_row(query, width, outer)?;
        Ok(row.into_iter().map(|(value, _)| value).collect())
    }

    /// The same, with what is known of each.
    pub(super) fn looked_row(
        &self,
        query: &sql::Query,
        width: usize,
        outer: Scope<'_>,
    ) -> Result<Vec<(Expr, Look)>, SqlError> {
        let named = |n| Called::Numbered(format!("__q{n}_"));
        let (n, bound, looks) = self.only(query, &outer, named)?;
        let values = looks.len();
        if values != width {
            return Err(SqlError::AssignedArity {
                columns: width,
                values,
                at: query.at,
            });
        }
        let names = (0..width).map(|place| format!("__q{n}_{place}"));
        let Only::Collected(rows) = bound else {
            return Ok(names.map(variable).zip(looks).collect());
        };
        let fields = names.clone().map(|name| (name.clone(), variable(name)));
        let row = Expr::new(ExprKind::RecordLiteral(fields.collect()));
        self.collect(rows, n, row);
        let only = PostgresFunction::Only.name();
        let only = Expr::new(call(only, vec![variable(format!("__q{n}"))]));
        let values = names.map(|property| {
            Expr::new(ExprKind::PropertyAccess {
                expr: Box::new(only.clone()),
                property,
            })
        });
        Ok(values.zip(looks).collect())
    }

    /// The only row of `query`, inside `outer`, whose columns are `called` by its number: that
    /// number, how the row is given and what is known of its columns.
    ///
    /// Where nothing says that it returns but one at most, all are to be collected, two of them
    /// being enough to tell that it does not.
    fn only(
        &self,
        query: &sql::Query,
        outer: &Scope<'_>,
        called: impl Fn(usize) -> Called,
    ) -> Result<(usize, Only, Vec<Look>), SqlError> {
        let limit = query.limit.as_ref();
        let is_limited = limit.is_some_and(|limit| {
            limit.ties == sql::Ties::Left
                && matches!(
                    limit.count.kind,
                    sql::ExprKind::Literal(Value::Int64(0 | 1))
                )
        });
        let n = self.take();
        let Queried {
            body,
            headings,
            rows,
            fields: _,
        } = query_in(query, self.nest(outer, n), called(n))?;
        let (_, looks) = told(headings);
        let is_whole = query.group_by.is_none() && rows == Kind::Groups;
        if is_whole || is_limited || is_of_no_table(query) {
            self.push(body, Rows::AtMostOne);
            return Ok((n, Only::Bound, looks));
        }
        let mut all = vec![super::call(body, Presence::Required)];
        if limit.is_none() {
            all.push(SimpleQueryStatement::Limit(LimitClause {
                span: Span::DUMMY,
                count: literal(Value::Int64(2)),
            }));
        }
        Ok((n, Only::Collected(all), looks))
    }

    /// What is known of the only column of `query`, inside `outer`.
    ///
    /// That takes lowering it, which counts for nothing. It is done once for each subquery of a
    /// statement, also of those in one that is looked at.
    pub(super) fn look(&self, query: &sql::Query, outer: Scope<'_>) -> Look {
        if let Some(look) = self.tally.look(query.at) {
            return look;
        }
        let tally = self.tally.clone();
        let apart = Subqueries {
            tally: &tally,
            ..self.apart()
        };
        let n = apart.take();
        let called = Called::Single(format!("__q{n}_0"));
        let lowered = query_in(query, apart.nest(&outer, n), called);
        let heading = lowered
            .ok()
            .and_then(|query| query.headings.into_iter().next());
        let look = heading.map_or(Look::PLAIN, |heading| heading.look);
        self.tally.looked(query.at, look.clone());
        look
    }

    /// `ARRAY(query)`: the values of all its rows, in their order.
    pub(crate) fn array(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        given: Given,
    ) -> Result<ExprKind, SqlError> {
        let n = self.take();
        let value = format!("__q{n}_0");
        let called = given.called(value.clone());
        let Queried { body, .. } = query_in(query, self.nest(&outer, n), called)?;
        let all = vec![super::call(body, Presence::Required)];
        self.collect(all, n, variable(value));
        let none = Expr::new(ExprKind::ListLiteral(Vec::new()));
        Ok(ExprKind::Coalesce(vec![variable(format!("__q{n}")), none]))
    }

    /// The list of all rows of `query` inside `outer`, a record for each, and what its columns are
    /// called and known for: the fields of a record are [`field`]s in their order.
    pub(super) fn all_rows(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<(Expr, Vec<(String, Look)>), SqlError> {
        let n = self.take();
        let prefix = format!("__q{n}_");
        let called = Called::Numbered(prefix.clone());
        let Queried { body, headings, .. } = query_in(query, self.nest(&outer, n), called)?;
        let headings = headings.into_iter();
        let headings: Vec<_> = headings.map(|one| (one.name, one.look)).collect();
        let fields = (0..headings.len()).map(|place| {
            let value = variable(format!("{prefix}{place}"));
            (field(place), value)
        });
        let row = Expr::new(ExprKind::RecordLiteral(fields.collect()));
        self.collect(vec![super::call(body, Presence::Required)], n, row);
        let none = Expr::new(ExprKind::ListLiteral(Vec::new()));
        let rows = ExprKind::Coalesce(vec![variable(format!("__q{n}")), none]);
        Ok((Expr::new(rows), headings))
    }

    /// The statement that binds the rows of `query` inside `outer`, and their columns.
    pub(super) fn every_row(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
    ) -> Result<derived::Bound, SqlError> {
        let n = self.take();
        let (rows, columns, _) = derived::of_one(query, self.nest(&outer, n), n)?;
        Ok((rows, columns))
    }

    /// Adds `statement`, which binds what is read after it.
    pub(super) fn ask(&self, statement: SimpleQueryStatement) {
        self.calls.borrow_mut().push(statement);
    }

    /// Adds the call that collects `value` of `rows`, for subquery `n`.
    fn collect(&self, rows: Vec<SimpleQueryStatement>, n: usize, value: Expr) {
        let one = Expr::new(ExprKind::ListLiteral(vec![value]));
        let all = collected(one);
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
    /// `WHERE` accepts, and its items lowered when `reads` asks for them.
    ///
    /// What is more than `SELECT … FROM … WHERE …`, such as one with `GROUP BY`, `LIMIT` or
    /// `UNION`, is called as a whole, and its rows are filtered then.
    fn filtered(
        &self,
        query: &sql::Query,
        outer: Scope<'_>,
        n: usize,
        reads: Reads,
    ) -> Result<(Vec<SimpleQueryStatement>, Vec<Expr>), SqlError> {
        if !is_plain(query) {
            return self.called(query, &outer, n, reads);
        }
        let nest = self.nest(&outer, n);
        let from = From::lower(query, nest)?;
        let scope = Scope::nested(&from.tables, Some(&outer));
        let lowered = |width: usize| {
            let refused = || SqlError::unsupported(Construct::Subquery, query.at);
            let items = values_of(query).ok_or_else(refused)?;
            fits(query, items.len(), width)?;
            let lowered = items.iter().map(|item| scope.expr(item));
            Ok::<_, SqlError>((lowered.collect::<Result<Vec<_>, _>>()?, items))
        };
        let (items, extra) = match reads {
            Reads::Rows => (Vec::new(), None),
            Reads::Items(width) => (lowered(width)?.0, None),
            Reads::Member(sought) => {
                let (items, reads) = lowered(sought.width())?;
                let condition = sought.is_met_by(items);
                (Vec::new(), Some(Extra { reads, condition }))
            }
        };
        let parts = from.into_parts(nest, Vec::new(), extra)?;
        Ok((parts, items))
    }

    /// The same of a query that is called as a whole.
    fn called(
        &self,
        query: &sql::Query,
        outer: &Scope<'_>,
        n: usize,
        reads: Reads,
    ) -> Result<(Vec<SimpleQueryStatement>, Vec<Expr>), SqlError> {
        let prefix = format!("__q{n}_");
        let nest = self.nest(outer, n);
        let Queried { body, headings, .. } =
            query_in(query, nest, Called::Numbered(prefix.clone()))?;
        let mut parts = vec![super::call(body, Presence::Required)];
        let bound = |width: usize| {
            fits(query, headings.len(), width)?;
            let names = (0..width).map(|place| variable(format!("{prefix}{place}")));
            Ok::<_, SqlError>(names.collect::<Vec<_>>())
        };
        let items = match reads {
            Reads::Rows => Vec::new(),
            Reads::Items(width) => bound(width)?,
            Reads::Member(sought) => {
                let items = bound(sought.width())?;
                parts.push(super::filter_statement(sought.is_met_by(items)));
                Vec::new()
            }
        };
        Ok((parts, items))
    }

    /// Where subquery `n` inside `outer` is lowered.
    fn nest<'n>(&'n self, outer: &'n Scope<'n>, n: usize) -> Nest<'n> {
        Nest {
            schema: self.schema,
            tally: self.tally,
            outer: Some(outer),
            naming: Naming::Fresh(n),
            around: &self.around,
            asides: self.asides,
            merged: self.merged,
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

/// The field of a record that has the value at this `place` of a row, from 0.
pub(super) fn field(place: usize) -> String {
    format!("c{place}")
}

/// The values that `query` selects, unless one of them stands for all columns of a table.
fn values_of(query: &sql::Query) -> Option<Vec<&sql::Expr>> {
    query.items.iter().map(sql::SelectItem::expr).collect()
}

/// Refuses `query`, which returns `given` columns, where `width` are compared with them.
fn fits(query: &sql::Query, given: usize, width: usize) -> Result<(), SqlError> {
    let amiss = match given.cmp(&width) {
        Ordering::Equal => return Ok(()),
        Ordering::Greater => Amiss::Many,
        Ordering::Less => Amiss::Few,
    };
    Err(SqlError::SubqueryArity {
        amiss,
        at: query.at,
    })
}

/// Whether `expr` calls an aggregate.
pub(super) fn is_aggregated(expr: &sql::Expr) -> bool {
    matches!(&expr.kind, sql::ExprKind::Function(function) if is_aggregate(&function.name))
}

/// Whether `query` selects from no table, and has one row for that.
fn is_of_no_table(query: &sql::Query) -> bool {
    let gives_one = |item: &sql::SelectItem| match item {
        sql::SelectItem::Expr { expr, .. } => !expr.any(&gives_rows),
        sql::SelectItem::Star | sql::SelectItem::TableStar(_) => false,
    };
    query.from.is_empty() && query.items.iter().all(gives_one)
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
    query.group_by.is_none()
        && query.having.is_none()
        && query.limit.is_none()
        && query.offset.is_none()
        && query.items.iter().all(is_of_a_row)
}

/// The list of what `value` is of each row, less what is null.
pub(super) fn collected(value: Expr) -> Expr {
    Expr::new(ExprKind::Aggregate {
        func: AggregateFunc::Collect,
        expr: Some(Box::new(value)),
        expr2: None,
        distinct: false,
        order_by: None,
        filter: None,
    })
}

/// `count(*)`, or `count(expr)`.
pub(super) fn count(expr: Option<Expr>) -> Expr {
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
pub(super) fn literal(value: Value) -> Expr {
    Expr::new(ExprKind::Literal(value))
}

/// The variable `name`.
fn variable(name: String) -> Expr {
    Expr::new(ExprKind::Variable(name))
}
