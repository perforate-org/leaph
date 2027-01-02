//! SQL value expressions as GQL expressions.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::iter;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, Expr, ExprKind, TruthValue, UnaryOp, ValueType, WhenClause};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;
use leaph_gql::type_check::types::is_string_vt;

use super::day::{held, is_clock, is_interval, quoted, since_midnight};
use super::fresh::drawing;
use super::function::{call, is_aggregate, json, makes_array, text, texts};
use super::known::{Known, known_reckoned};
use super::merge::MERGE_ACTION;
use super::search::joining;
use super::shown::{Shown, is_written};
use super::subquery::{Given, Subqueries};
use super::table::{Column, Sight, Table};
use super::window::{Carrying, Windowing, Windows, reads};
use super::{Kind, ambiguous, has_aggregate};
use crate::catalog::ColumnType;
use crate::error::{Construct, Location, Position, Sought, SqlError};
use crate::label::ranked;
use crate::literal;
use crate::syntax::ast as sql;

/// The name of an element of a list in the predicate on it. It is never free in an expression that
/// is lowered: one inside it is out of its scope there.
pub(super) const EACH: &str = "__each";

/// The tables an expression may read columns from.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    /// The tables in `FROM` that are visible here, in order.
    tables: &'a [Table],
    /// The scope of the query this one is a subquery of: its tables are visible here too,
    /// behind this query's own.
    outer: Option<&'a Scope<'a>>,
    /// Where the subqueries of an expression here are lowered; `None` where SQL may have one
    /// but this front end does not lower it.
    subqueries: Option<&'a Subqueries<'a>>,
    /// Where window functions may be.
    windowing: Windowing<'a>,
    /// The place of the table that the expression joins, if it is a condition that does.
    joining: Option<usize>,
    /// What there is before the rows are made groups of, where the expression is read after.
    groups: Option<Before<'a>>,
    /// What its rows are.
    rows: Kind,
    /// Whether a subquery here may make a value of all its rows.
    whole: Whole,
}

/// Whether a subquery may make a value of all rows of a query that has no groups yet.
#[derive(Clone, Copy)]
enum Whole {
    /// Not where the expression is.
    Never,
    /// There, and the query is written here.
    Of(Location),
    /// There, for all that is known: it is but looked at.
    Looked,
}

/// What an expression that is read of groups of rows has of what there is before.
#[derive(Clone, Copy)]
struct Before<'a> {
    /// Where the subqueries within what is made of the rows of a group are lowered.
    subqueries: &'a Subqueries<'a>,
    /// What is carried of the groups for the subqueries that are asked of each.
    carrying: &'a Carrying<'a>,
}

/// What makes one condition of two.
type Joiner = fn(Box<Expr>, Box<Expr>) -> ExprKind;

/// What makes one condition of two, if `op` does, and the place that either has in it.
fn joiner(op: sql::Operator) -> Option<(Joiner, Position)> {
    match op {
        sql::Operator::And => Some((ExprKind::And, Position::And)),
        sql::Operator::Or => Some((ExprKind::Or, Position::Or)),
        sql::Operator::Arithmetic(_)
        | sql::Operator::Compare(_)
        | sql::Operator::Modulo
        | sql::Operator::Matches(_)
        | sql::Operator::Concat
        | sql::Operator::Json(_) => None,
    }
}

/// `why` the expression `sql` is refused: if it is for how many columns a query in it returns, it is
/// told of where the query is put to use.
fn counted(mut why: SqlError, sql: &sql::Expr) -> SqlError {
    if let SqlError::SubqueryArity { at, .. } = &mut why
        && let sql::ExprKind::Subquery(query) | sql::ExprKind::InQuery(_, _, query, _) = &sql.kind
        && *at == query.at
    {
        *at = sql.at;
    }
    why
}

/// The test that `IS value` is, or the contrary.
const fn tested(value: TruthValue, negation: sql::Negation) -> Position {
    Position::Is(match (value, negation) {
        (TruthValue::True, sql::Negation::Plain) => "IS TRUE",
        (TruthValue::True, sql::Negation::Negated) => "IS NOT TRUE",
        (TruthValue::False, sql::Negation::Plain) => "IS FALSE",
        (TruthValue::False, sql::Negation::Negated) => "IS NOT FALSE",
        (TruthValue::Unknown, sql::Negation::Plain) => "IS UNKNOWN",
        (TruthValue::Unknown, sql::Negation::Negated) => "IS NOT UNKNOWN",
    })
}

impl<'a> Scope<'a> {
    /// A scope over `tables`.
    pub(crate) fn new(tables: &'a [Table]) -> Self {
        Self::nested(tables, None)
    }

    /// A scope over `tables`, inside `outer` when it is a subquery's.
    pub(crate) fn nested(tables: &'a [Table], outer: Option<&'a Scope<'a>>) -> Self {
        Self {
            tables,
            outer,
            subqueries: None,
            windowing: Windowing::Nowhere,
            joining: None,
            groups: None,
            rows: Kind::Rows,
            whole: Whole::Never,
        }
    }

    /// The scope of its own tables alone.
    pub(super) fn of_own(self) -> Self {
        Self::new(self.tables)
    }

    /// This scope, of the rows that the query written `at` selects: all of them are one group if a
    /// subquery here makes a value of them.
    pub(super) fn may_be_whole(self, at: Option<Location>) -> Self {
        Self {
            whole: at.map_or(Whole::Never, Whole::Of),
            ..self
        }
    }

    /// This scope, of rows whose values are but looked at.
    pub(super) const fn looked(self) -> Self {
        Self {
            whole: Whole::Looked,
            ..self
        }
    }

    /// This scope, in the condition that joins the table at the `place`.
    pub(super) const fn joining(self, place: Option<usize>) -> Self {
        Self {
            joining: place,
            ..self
        }
    }

    /// This scope, lowering the subqueries of its expressions into `subqueries`.
    pub(crate) fn lowering(self, subqueries: &'a Subqueries<'a>) -> Self {
        Self {
            subqueries: Some(subqueries),
            ..self
        }
    }

    /// This scope, where the functions of its expressions may be of `windows`.
    pub(super) fn windowed(self, windows: &'a Windows<'a>) -> Self {
        Self {
            windowing: Windowing::Here(windows),
            ..self
        }
    }

    /// This scope, whose rows are groups of them: `carrying` what subqueries read of each, and
    /// with those that are asked of each row before in `subqueries`.
    pub(super) const fn grouped(
        self,
        subqueries: &'a Subqueries<'a>,
        carrying: &'a Carrying<'a>,
    ) -> Self {
        Self {
            groups: Some(Before {
                subqueries,
                carrying,
            }),
            rows: Kind::Groups,
            ..self
        }
    }

    /// `value`, the default of a column, for a row of this scope: what each row has one of its
    /// own of is drawn for it.
    pub(super) fn default_value(self, value: Expr) -> Expr {
        match (drawing(&value), self.asking()) {
            (Some((drawn, args)), Some(draws)) => Expr::new(draws.draw(drawn, args.to_vec())),
            _ => value,
        }
    }

    /// Where the subqueries of its expressions are lowered, if they are.
    pub(super) const fn asking(self) -> Option<&'a Subqueries<'a>> {
        self.subqueries
    }

    /// This scope, lowering the subqueries of its expressions into `asking`, if they are.
    pub(super) const fn asking_in(self, asking: Option<&'a Subqueries<'a>>) -> Self {
        Self {
            subqueries: asking,
            ..self
        }
    }

    /// Whether a column of one of its own tables reads a variable that `is_it`.
    pub(super) fn reads(self, is_it: &dyn Fn(&str) -> bool) -> bool {
        self.tables.iter().any(|table| table.reads(is_it))
    }

    /// What its rows are.
    pub(super) const fn rows(self) -> Kind {
        self.rows
    }

    /// This scope, within what a window function is of: its rows are the same, and so is what is
    /// asked of them.
    pub(super) const fn in_window(self) -> Self {
        Self {
            windowing: self.windowing.inside(),
            ..self
        }
    }

    /// This scope, within the arguments of a function of several rows.
    pub(super) const fn inside(self) -> Self {
        Self {
            windowing: self.windowing.inside(),
            subqueries: match self.groups {
                Some(before) => Some(before.subqueries),
                None => self.subqueries,
            },
            groups: None,
            rows: Kind::Rows,
            whole: Whole::Never,
            ..self
        }
    }

    /// Whether `expr` calls an aggregate that is of the rows here.
    pub(super) fn is_aggregated(self, expr: &sql::Expr) -> bool {
        let sql::ExprKind::Function(function) = &expr.kind else {
            return false;
        };
        is_aggregate(&function.name) && self.aggregating(function).is_none()
    }

    /// The enclosing query whose rows the aggregate `function` makes a value of, if it is not of
    /// the rows here: the nearest that has a column which it reads.
    pub(super) fn aggregating(self, function: &sql::Function) -> Option<&'a Scope<'a>> {
        let read = RefCell::new(Vec::new());
        for expr in function.exprs() {
            let _none = expr.any(&|expr| {
                let row = self.row_of(expr).ok().flatten();
                let table = row.or_else(|| {
                    let sql::ExprKind::Column { table, column } = &expr.kind else {
                        return None;
                    };
                    let part = self.part(table.as_ref(), column);
                    let part = part.map(|(owner, _)| owner);
                    part.or_else(|| self.owner(table.as_ref(), column).ok())
                });
                read.borrow_mut().extend(table);
                false
            });
        }
        let read = read.into_inner();
        let has_one = |scope: &Scope<'_>| {
            let mut read = read.iter();
            read.any(|table| scope.tables.iter().any(|own| std::ptr::eq(own, *table)))
        };
        if has_one(&self) {
            return None;
        }
        iter::successors(self.outer, |scope| scope.outer).find(|scope| has_one(scope))
    }

    /// The value that the aggregate `function` makes of a group of the rows here, as a subquery
    /// reads it; `call` is all of it.
    pub(super) fn aggregated(
        self,
        function: &sql::Function,
        call: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        if let Some(groups) = self.groups {
            let value = Expr::new(self.function_here(function, call)?);
            return Ok(groups.carrying.read(&value).kind);
        }
        match (self.whole, self.subqueries) {
            (Whole::Looked, _) => return self.function_here(function, call),
            (Whole::Of(at), Some(asking)) => asking.make_whole(at),
            (Whole::Of(_), None) | (Whole::Never, _) => {}
        }
        Err(SqlError::unsupported(Construct::Function, call.at))
    }

    /// Where window functions may be.
    pub(super) const fn windowing(self) -> Windowing<'a> {
        self.windowing
    }

    /// The tables in scope, in order.
    pub(crate) fn tables(self) -> &'a [Table] {
        self.tables
    }

    /// The table that `qualifier` names, here or else in an enclosing query.
    pub(crate) fn table(self, qualifier: &sql::Qualifier) -> Result<&'a Table, SqlError> {
        let mut tables = self.tables.iter();
        match tables.find(|table| table.is_named(qualifier)) {
            Some(table) => Ok(table),
            None => match self.outer {
                Some(outer) => outer.table(qualifier),
                None => Err(self.without(qualifier)),
            },
        }
    }

    /// That no table is called as `qualifier` has it.
    fn without(self, qualifier: &sql::Qualifier) -> SqlError {
        let mut renamed = self.tables.iter().filter(|table| {
            let label = table.any_label();
            label.is_some_and(|label| label.eq_ignore_ascii_case(&qualifier.table))
        });
        SqlError::NoTable {
            name: qualifier.table.clone(),
            alias: renamed.next().map(|table| table.name().to_owned()),
            at: qualifier.at,
        }
    }

    /// What was done to a row, if it is one that `MERGE` returns.
    pub(super) fn merge_action(self) -> Option<ExprKind> {
        let mut tables = self.tables.iter();
        let own = tables.find_map(|table| table.hidden_as(MERGE_ACTION));
        match own {
            Some(own) => Some(own.kind.clone()),
            None => self.outer.and_then(|outer| outer.merge_action()),
        }
    }

    /// The column `column` of the table `table` names, or else, unqualified, of the one table
    /// that can have it: a table of this query, or else one of an enclosing query; with its
    /// name as the table spells it.
    pub(crate) fn column(
        self,
        table: Option<&sql::Qualifier>,
        column: &sql::Name,
    ) -> Result<(Expr, String), SqlError> {
        if let Some((owner, field)) = self.part(table, column) {
            return Ok((
                owner.column(&field, Sight::Joined)?.0,
                column.folded.clone(),
            ));
        }
        let owner = self.owner(table, column)?;
        let sight = match self.joining {
            Some(place) if place == owner.place() => Sight::Joining,
            Some(_) | None => Sight::Joined,
        };
        let either = owner
            .either(column, self.tables)
            .filter(|_| table.is_none());
        let found = owner.column(column, sight);
        let (read, name) = found.map_err(|why| why.read_of(table))?;
        let read = match self.outer.and_then(|outer| outer.carrying(owner)) {
            Some(carrying) => carrying.read(&read),
            None => read,
        };
        match either {
            Some(either) => Ok((self.expr(&either.expr())?, name)),
            None => Ok((read, name)),
        }
    }

    /// What carries what is read of `owner`, if that is of an enclosing query here whose groups are
    /// asked.
    fn carrying(self, owner: &Table) -> Option<&'a Carrying<'a>> {
        if self.tables.iter().any(|table| std::ptr::eq(table, owner)) {
            return self.groups.map(|before| before.carrying);
        }
        self.outer.and_then(|outer| outer.carrying(owner))
    }

    /// The table that [`Scope::column`] reads `column` from.
    pub(super) fn owner(
        self,
        table: Option<&sql::Qualifier>,
        column: &sql::Name,
    ) -> Result<&'a Table, SqlError> {
        if let Some(table) = table {
            return self.table(table);
        }
        let candidates = self
            .tables
            .iter()
            .filter(|table| table.may_have(column) && !table.hides(column, self.tables))
            .filter(|table| !table.is_listed());
        // An `id` that somebody declares, here or around, is meant before one that nobody does.
        let (lent, own): (Vec<_>, Vec<_>) = candidates.partition(|table| table.lends(column));
        let outer = || {
            let outer = self.outer.and_then(|outer| outer.owner(None, column).ok());
            outer.filter(|table| table.may_have(column))
        };
        match (own.as_slice(), lent.as_slice()) {
            ([table], _) => Ok(table),
            ([_, _, ..], _) => Err(ambiguous(column)),
            ([], [first, others @ ..]) => match outer().filter(|table| !table.lends(column)) {
                Some(table) => Ok(table),
                None if others.is_empty() => Ok(first),
                None => Err(ambiguous(column)),
            },
            ([], []) => {
                if let Some(table) = outer() {
                    return Ok(table);
                }
                match self.tables {
                    [table] => Ok(table),
                    _ => Err(SqlError::UnknownColumn {
                        table: None,
                        column: column.written.clone(),
                        sought: Sought::Alone,
                        at: column.at,
                    }),
                }
            }
        }
    }

    /// Every column of the tables. Those that a `USING` has made one are first among those of the
    /// tables that it joins, and once.
    pub(crate) fn all_columns(self) -> Result<Vec<Column>, SqlError> {
        let shown = self.tables.iter().filter(|table| !table.is_listed());
        let mut tables: Vec<_> = shown.collect();
        tables.sort_by_key(|table| table.place());
        let mut all = Vec::new();
        for table in &tables {
            for mut column in table.all_columns()? {
                let name = sql::Name {
                    folded: column.name.clone(),
                    written: column.name.clone(),
                    at: None,
                };
                if table.hides(&name, self.tables) {
                    continue;
                }
                if let Some(either) = table.either(&name, self.tables) {
                    column.read = self.expr(&either.expr())?;
                }
                all.push((table.place(), column));
            }
        }
        let merged = tables.iter().flat_map(|table| table.merged(self.tables));
        let mut merged: Vec<_> = merged.collect();
        merged.sort_by_key(|same| (same.within.len(), Reverse(same.nth)));
        for same in merged {
            let is_within = |(place, _): &(usize, _)| same.within.contains(place);
            let Some(first) = all.iter().position(is_within) else {
                continue;
            };
            let is_it = |(place, column): &(usize, Column)| {
                same.within.contains(place) && column.name.eq_ignore_ascii_case(&same.name)
            };
            if let Some(moved) = all.get_mut(first..)
                && let Some(at) = moved.iter().position(is_it)
                && let Some(moved) = moved.get_mut(..=at)
            {
                moved.rotate_right(1);
            }
        }
        Ok(all.into_iter().map(|(_, column)| column).collect())
    }

    /// Where the subquery at `at` is lowered.
    pub(super) fn subqueries(self, at: &sql::Expr) -> Result<&'a Subqueries<'a>, SqlError> {
        self.subqueries
            .ok_or_else(|| SqlError::unsupported(Construct::Subquery, at.at))
    }

    /// The `width` values of the only row of `query`.
    pub(super) fn only_row(self, query: &sql::Query, width: usize) -> Result<Vec<Expr>, SqlError> {
        let refused = || SqlError::unsupported(Construct::Subquery, query.at);
        let subqueries = self.subqueries.ok_or_else(refused)?;
        subqueries.only_row(query, width, self)
    }

    /// `sql` in the `place` of a condition that only needs to hold: as [`Scope::expr`], except that
    /// `value IN (SELECT …)` and its like become a semi-join, which never has to tell false from
    /// unknown.
    pub(super) fn condition(self, sql: &sql::Expr, place: Position) -> Result<Expr, SqlError> {
        if let sql::ExprKind::InQuery(value, op, query, sql::Negation::Plain) = &sql.kind {
            self.fit(sql)?;
            let sought = self.sought(value, *op)?;
            let asking = self.subqueries(sql)?;
            let met = asking.semi_join(sought, query, self);
            return met.map(Expr::new).map_err(|why| counted(why, sql));
        }
        self.truth(sql, place)
    }

    /// `sql` as a subquery of the expression reads it: where that is asked of groups, what is made
    /// of one is carried to it.
    pub(super) fn asked(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        self.carried(self.expr(sql)?, sql.at)
    }

    /// `value`, which is written `at`, as a subquery reads it, in the same way.
    pub(super) fn carried(self, value: Expr, at: Location) -> Result<Expr, SqlError> {
        let Some(before) = self.groups else {
            return Ok(value);
        };
        if !has_aggregate(&value) && !reads(&value, &|_| true) {
            return Ok(value);
        }
        if reads(&value, &|name| {
            self.subqueries.is_some_and(|own| own.binds(name))
        }) {
            return Err(SqlError::unsupported(Construct::Subquery, at));
        }
        Ok(before.carrying.read(&value))
    }

    /// `sql` as a GQL expression.
    ///
    /// Each kind is lowered by one of three functions, so that what is in another takes little of
    /// the stack.
    pub(crate) fn expr(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        if let Some(asking) = self.asking() {
            asking.count(sql.at)?;
        }
        if let sql::ExprKind::Column { table, column } = &sql.kind {
            return match self.column(table.as_ref(), column) {
                Ok((expr, _)) => Ok(expr),
                Err(error) => self.record(sql)?.ok_or(error),
            };
        }
        self.fit(sql)?;
        // Queries nest on either side of these most of all.
        if let sql::ExprKind::Binary(left, op, right) = &sql.kind {
            return self.binary(left, *op, right).map(Expr::new);
        }
        if let Some(kind) = self.operated(sql)? {
            return Ok(Expr::new(kind));
        }
        if let Some(kind) = self.listed(sql)? {
            return Ok(Expr::new(kind));
        }
        let made = self.made(sql).map_err(|why| counted(why, sql));
        made.map(Expr::new)
    }

    /// `sql` if it is a value that is given, or what an operator makes of one or two.
    fn operated(self, sql: &sql::Expr) -> Result<Option<ExprKind>, SqlError> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are lowered elsewhere"
        )]
        Ok(Some(match &sql.kind {
            sql::ExprKind::Literal(value) => ExprKind::Literal(value.clone()),
            sql::ExprKind::Parameter(name) | sql::ExprKind::Given(name, _) => {
                ExprKind::Parameter(name.clone())
            }
            // The tree says it without them, and `GROUP BY (a + 1)` is by `a + 1`.
            sql::ExprKind::Paren(inner) => self.expr(inner)?.kind,
            sql::ExprKind::Not(inner) => ExprKind::Not(Box::new(self.truth(inner, Position::Not)?)),
            sql::ExprKind::Unary(op, inner) => {
                let known = self.known(inner);
                let mut expr = self.boxed(inner)?;
                if *op == UnaryOp::Neg && is_clock(&known) {
                    expr = Box::new(since_midnight(*expr));
                }
                let is_written = matches!(expr.kind, ExprKind::Literal(_));
                let signed = Expr::new(ExprKind::UnaryOp { op: *op, expr });
                if is_written || *op == UnaryOp::Pos {
                    signed.kind
                } else {
                    held(signed, &known).kind
                }
            }
            sql::ExprKind::IsNull(inner, negation) => self.is_null(inner, *negation)?,
            sql::ExprKind::IsTruth(inner, value, negation) => ExprKind::IsTruth {
                expr: Box::new(self.truth(inner, tested(*value, *negation))?),
                value: *value,
                negated: matches!(negation, sql::Negation::Negated),
            },
            sql::ExprKind::IsDistinct(left, right, negation) => {
                self.is_distinct(left, right, *negation)?
            }
            _ => return Ok(None),
        }))
    }

    /// `sql` if it is a list, or tells whether a value is among some.
    fn listed(self, sql: &sql::Expr) -> Result<Option<ExprKind>, SqlError> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are lowered elsewhere"
        )]
        Ok(Some(match &sql.kind {
            sql::ExprKind::Array(entries) => {
                let common = self.type_of(sql).as_ref().and_then(entry);
                let entries = entries
                    .iter()
                    .map(|entry| self.of_common(entry, common.as_ref()));
                ExprKind::ListLiteral(entries.collect::<Result<_, _>>()?)
            }
            sql::ExprKind::InList(inner, list, negation)
                if matches!(inner.kind, sql::ExprKind::Tuple(_)) =>
            {
                self.tuple_in(inner, list, *negation)?
            }
            sql::ExprKind::InList(inner, list, negation) => ExprKind::InList {
                expr: Box::new(self.of_common(inner, self.common_of(list).as_ref())?),
                list: list
                    .iter()
                    .map(|item| self.beside(item, inner))
                    .collect::<Result<_, _>>()?,
                negated: matches!(negation, sql::Negation::Negated),
            },
            sql::ExprKind::Between {
                expr,
                low,
                high,
                symmetry,
                negation,
            } => {
                let is_twice = |sql: &sql::Expr| {
                    matches!(
                        sql.kind,
                        sql::ExprKind::Between { .. } | sql::ExprKind::Tuple(_)
                    )
                };
                // Each end is written twice too where they may be the other way round.
                if *symmetry == sql::Symmetry::Symmetric
                    && [low, high].iter().any(|end| end.any(&is_twice))
                {
                    return Err(SqlError::unsupported(Construct::Expression, sql.at));
                }
                for each in [expr, low, high] {
                    self.refuse_row(each)?;
                }
                let of = self.common_of([&**expr, &**low, &**high]);
                let end = |end| {
                    let value = match &of {
                        Some(of) if is_quoted(end) => literal::beside(self.expr(end)?, of),
                        _ => self.beside(end, expr)?,
                    };
                    Ok::<_, SqlError>(ranked(value, of.as_ref()))
                };
                let ends = (end(low)?, end(high)?);
                // Without a list to hold it, what is computed is written twice.
                #[cfg(not(feature = "cypher"))]
                if expr.any(&|sql| matches!(sql.kind, sql::ExprKind::Between { .. })) {
                    return Err(SqlError::unsupported(Construct::Expression, sql.at));
                }
                let common = self.common_of([&**low, &**high]);
                let expr = ranked(self.of_common(expr, common.as_ref())?, of.as_ref());
                let within = between(expr, ends, *symmetry);
                match negation {
                    sql::Negation::Plain => within,
                    sql::Negation::Negated => ExprKind::Not(Box::new(Expr::new(within))),
                }
            }
            _ => return Ok(None),
        }))
    }

    /// `sql`, which is a call, a cast, a query or the like. What is none of these is no value.
    fn made(self, sql: &sql::Expr) -> Result<ExprKind, SqlError> {
        // Each is handed on as it comes: queries nest, and this is once in the stack for each.
        match &sql.kind {
            sql::ExprKind::Function(function) => self.function(function, sql),
            sql::ExprKind::Over(over) => self.over(over, sql),
            sql::ExprKind::Routine(call) => self.called(call, sql),
            sql::ExprKind::Program(program) => self.program(program, sql),
            sql::ExprKind::Attempt(value) => {
                let value = vec![self.expr(value)?];
                Ok(call(PostgresFunction::Attempt.name(), value))
            }
            sql::ExprKind::Told(came, field) => {
                let (came, _) = self.column(None, &sql::Name::quoted(came))?;
                Ok(ExprKind::PropertyAccess {
                    expr: Box::new(came),
                    property: field.name().to_owned(),
                })
            }
            sql::ExprKind::Raise(said) => {
                let said = said.iter().map(|one| self.expr(one));
                let said = said.collect::<Result<_, _>>()?;
                Ok(call(PostgresFunction::Raised.name(), said))
            }
            sql::ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => {
                let common = self.known(sql).beside();
                self.case(operand.as_deref(), whens, otherwise.as_deref(), |result| {
                    self.of_common(result, common.as_ref())
                })
            }
            sql::ExprKind::Cast(inner, target) => self.cast(inner, target, sql.at),
            sql::ExprKind::Alike(value, other) => self.alike(value, other, sql.at),
            sql::ExprKind::Element(array, place) => self.element(array, place),
            sql::ExprKind::Exists(query) => self.subqueries(sql)?.exists(query, self),
            sql::ExprKind::InQuery(value, op, query, negation) => {
                let sought = self.sought(value, *op)?;
                self.subqueries(sql)?
                    .in_query(&sought, query, *negation, self)
            }
            sql::ExprKind::Subquery(query) => {
                self.subqueries(sql)?.scalar(query, self, Given::Values)
            }
            sql::ExprKind::Rows(query) => self.subqueries(sql)?.array(query, self, Given::Values),
            #[cfg(feature = "cypher")]
            sql::ExprKind::Quantified {
                left,
                test,
                quantity,
                array,
            } => self.quantified((left, *test), *quantity, array),
            #[cfg(feature = "cypher")]
            sql::ExprKind::Like {
                expr,
                pattern,
                escape,
                case,
                negation,
            } => self.like(expr, pattern, escape.as_deref(), *case, *negation),
            _ => {
                let record = self.record(sql)?;
                let refused = || SqlError::unsupported(Construct::Expression, sql.at);
                Ok(record.ok_or_else(refused)?.kind)
            }
        }
    }

    /// `left op right`.
    ///
    /// Chains of `AND` and `OR` may be long, and are followed without going deeper.
    fn binary(
        self,
        left: &sql::Expr,
        op: sql::Operator,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let Some(own) = joiner(op) else {
            if let sql::Operator::Arithmetic(op) = op
                && op != BinaryOp::Div
            {
                return self.arithmetic(left, op, right);
            }
            if let sql::Operator::Compare(op) = op {
                return self.compared(left, op, right);
            }
            return self.unchained(left, op, right);
        };
        let mut links = vec![(own, right)];
        let mut first = left;
        while let sql::ExprKind::Binary(left, op, right) = &first.kind
            && let Some(own) = joiner(*op)
        {
            links.push((own, right));
            first = left;
        }
        let (_, place) = links.last().map_or(own, |(own, _)| *own);
        let mut made = self.truth(first, place)?.kind;
        for ((make, place), right) in links.into_iter().rev() {
            let right = self.truth(right, place)?;
            made = make(Box::new(Expr::new(made)), Box::new(right));
        }
        Ok(made)
    }

    /// `left op right`, which [`Scope::binary`] has no chain of.
    fn unchained(
        self,
        left: &sql::Expr,
        op: sql::Operator,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        match op {
            sql::Operator::Arithmetic(BinaryOp::Div) => {
                self.refuse_row(left)?;
                self.refuse_row(right)?;
                let (of_left, of_right) = (self.known(left), self.known(right));
                let is_clock = is_clock(&of_left);
                let of_both = known_reckoned((left, of_left), BinaryOp::Div, (right, of_right));
                let (mut left, right) = self.numbers(left, right)?;
                if is_clock {
                    left = since_midnight(left);
                }
                // The least integer has no room for what it is without its sign: only what is
                // divided by -1 may be too great.
                let is_smaller = matches!(right.kind, ExprKind::Literal(Value::Int64(0..)));
                let quotient = call(PostgresFunction::Quotient.name(), vec![left, right]);
                if is_smaller {
                    return Ok(quotient);
                }
                Ok(held(Expr::new(quotient), &of_both).kind)
            }
            sql::Operator::Arithmetic(op) => self.arithmetic(left, op, right),
            sql::Operator::Compare(op) => self.compared(left, op, right),
            sql::Operator::Modulo => {
                self.refuse_row(left)?;
                self.refuse_row(right)?;
                let (left, right) = self.numbers(left, right)?;
                Ok(ExprKind::Mod(Box::new(left), Box::new(right)))
            }
            sql::Operator::And => Ok(ExprKind::And(
                Box::new(self.truth(left, Position::And)?),
                Box::new(self.truth(right, Position::And)?),
            )),
            sql::Operator::Or => Ok(ExprKind::Or(
                Box::new(self.truth(left, Position::Or)?),
                Box::new(self.truth(right, Position::Or)?),
            )),
            sql::Operator::Matches(case) => {
                let function = match case {
                    sql::LetterCase::Sensitive => PostgresFunction::Matches,
                    sql::LetterCase::Insensitive => PostgresFunction::MatchesAnyCase,
                };
                self.postgres(function, left, right)
            }
            sql::Operator::Concat => self.together(left, right),
            sql::Operator::Json(function) => {
                if let Some(made) = self.of_texts(left, function, right)? {
                    return Ok(made);
                }
                let of_arrays = [
                    (JsonFunction::Contains, PostgresFunction::Contains),
                    (JsonFunction::Contained, PostgresFunction::Contained),
                ];
                let mut of_arrays = of_arrays.into_iter();
                let of_arrays = of_arrays.find(|(of_documents, _)| *of_documents == function);
                if let Some((_, function)) = of_arrays
                    && (self.is_array(left) || self.is_array(right))
                {
                    let values = vec![self.beside(left, right)?, self.beside(right, left)?];
                    return Ok(call(function.name(), values));
                }
                let mut right = self.expr(right)?;
                if matches!(function, JsonFunction::Extract | JsonFunction::ExtractText) {
                    right = literal::listed(right, &texts());
                }
                Ok(json(function, vec![self.expr(left)?, right]))
            }
        }
    }

    /// `sql`, which is one of some values, of the type that they have in `common`, as
    /// [`literal::alike`] has it.
    pub(super) fn of_common(
        self,
        sql: &sql::Expr,
        common: Option<&ValueType>,
    ) -> Result<Expr, SqlError> {
        let value = self.expr(sql)?;
        Ok(match common {
            Some(common) => literal::alike(value, self.known(sql).beside().as_ref(), common),
            None => value,
        })
    }

    /// `left` and `right`, one of which is divided by the other: a quoted literal is a number
    /// beside one.
    fn numbers(self, left: &sql::Expr, right: &sql::Expr) -> Result<(Expr, Expr), SqlError> {
        let one = |sql, other| {
            let own = quoted(sql, BinaryOp::Div, &self.known(other));
            self.of_common(sql, own.as_ref())
        };
        Ok((one(left, right)?, one(right, left)?))
    }

    /// `function` of `left` and `right`.
    fn postgres(
        self,
        function: PostgresFunction,
        left: &sql::Expr,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let both = vec![self.expr(left)?, self.expr(right)?];
        Ok(call(function.name(), both))
    }

    /// `CASE [operand] WHEN … THEN … [ELSE …] END`.
    pub(super) fn case(
        self,
        operand: Option<&sql::Expr>,
        whens: &[sql::Branch],
        otherwise: Option<&sql::Expr>,
        lowered: impl Fn(&sql::Expr) -> Result<Expr, SqlError>,
    ) -> Result<ExprKind, SqlError> {
        let when_clauses = whens
            .iter()
            .map(|when| {
                Ok(WhenClause {
                    span: Span::DUMMY,
                    condition: match operand {
                        Some(operand) => self.beside(&when.test, operand)?,
                        None => self.truth(&when.test, Position::When)?,
                    },
                    result: lowered(&when.result)?,
                })
            })
            .collect::<Result<_, SqlError>>()?;
        let else_clause = otherwise.map(lowered).transpose()?.map(Box::new);
        Ok(match operand {
            Some(operand) => ExprKind::CaseSimple {
                operand: self.boxed(operand)?,
                when_clauses,
                else_clause,
            },
            None => ExprKind::CaseSearched {
                when_clauses,
                else_clause,
            },
        })
    }

    /// `sql`, which is compared with `other`: a quoted literal is of the type of that.
    pub(super) fn beside(self, sql: &sql::Expr, other: &sql::Expr) -> Result<Expr, SqlError> {
        let value = Self::beside_shown(self.expr(sql)?, self.shown(other));
        let other = self.known(other);
        if is_interval(&other) && is_clock(&self.known(sql)) {
            return Ok(since_midnight(value));
        }
        Ok(match other.beside() {
            Some(declared)
                if self
                    .type_of(sql)
                    .is_some_and(|own| literal::is_wider(&declared, &own)) =>
            {
                literal::cast(value, declared)
            }
            Some(declared) => literal::beside(value, &declared),
            None => value,
        })
    }

    /// `left || right`: two texts, documents or the like, or an array and another or an entry.
    fn together(self, left: &sql::Expr, right: &sql::Expr) -> Result<ExprKind, SqlError> {
        let function = match (self.is_array(left), self.is_array(right)) {
            (true, false) if !says_array(right) => PostgresFunction::Appended,
            (false, true) if !says_array(left) => PostgresFunction::Prepended,
            (true, _) | (_, true) => PostgresFunction::Catenated,
            (false, false) => {
                let left_said = Box::new(self.joined(left, right)?);
                let right_said = Box::new(self.joined(right, left)?);
                let known = self.known_by(left, sql::Operator::Concat, right);
                return Ok(match joining(known.declared.as_ref()) {
                    Some(function) => call(function.name(), vec![*left_said, *right_said]),
                    None => ExprKind::Concat(left_said, right_said),
                });
            }
        };
        let values = vec![self.beside(left, right)?, self.beside(right, left)?];
        Ok(call(function.name(), values))
    }

    /// Whether `sql` says that it is an array.
    fn is_array(self, sql: &sql::Expr) -> bool {
        is_array(sql, &self.known(sql))
    }

    /// `sql`, which is put together with `other`: a quoted literal is a document, bytes or an
    /// array if that is one, and what is no text, beside one, is what it is written as.
    fn joined(self, sql: &sql::Expr, other: &sql::Expr) -> Result<Expr, SqlError> {
        if self.type_of(other).as_ref().is_some_and(is_whole) {
            return self.beside(sql, other);
        }
        let value = self.shown(sql).of(self.expr(sql)?);
        let is_plain = self.is_text(other) && !self.shown(sql).is_changed();
        let declared = self.type_of(sql);
        let is_array = matches!(declared, Some(ValueType::List { .. }));
        let is_read_alike = is_quoted(other) && declared.as_ref().is_some_and(is_whole);
        if !is_plain || is_array || is_read_alike {
            return Ok(value);
        }
        let is_known = declared.is_some_and(|own| !is_string_vt(&own));
        let value = self.written(sql, value);
        Ok(if is_known && !is_written(&value) {
            Expr::new(ExprKind::Cast {
                expr: Box::new(value),
                target: text(),
            })
        } else {
            value
        })
    }

    /// Whether `sql` says that it is a text.
    pub(super) fn is_text(self, sql: &sql::Expr) -> bool {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "whatever else is a text says its type"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.is_text(inner),
            sql::ExprKind::Literal(Value::Text(_)) => true,
            _ => self.type_of(sql).is_some_and(|own| is_string_vt(&own)),
        }
    }

    /// `array[place]`. A `name` is an array of letters, from 0 on, and a document has fields as well
    /// as places, also from 0 on.
    fn element(self, array: &sql::Expr, place: &sql::Expr) -> Result<ExprKind, SqlError> {
        if matches!(self.type_of(array), Some(ValueType::Json)) {
            let place = Expr::new(ExprKind::Cast {
                expr: Box::new(self.field(place)?),
                target: text(),
            });
            let path = Expr::new(ExprKind::ListLiteral(vec![place]));
            return Ok(json(JsonFunction::Extract, vec![self.expr(array)?, path]));
        }
        let one = || Expr::new(ExprKind::Literal(Value::Int64(1)));
        let is_name = matches!(self.shown(array), Shown::Own(ColumnType::Name));
        let mut at = literal::beside(self.expr(place)?, &ColumnType::Int4.value_type());
        if is_name || self.is_vector(array) {
            at = Expr::new(ExprKind::BinaryOp {
                left: Box::new(at),
                op: BinaryOp::Add,
                right: Box::new(one()),
            });
        }
        let array = self.expr(array)?;
        Ok(if is_name {
            call(PostgresFunction::Substring.name(), vec![array, at, one()])
        } else {
            call(PostgresFunction::Element.name(), vec![array, at])
        })
    }

    /// `sql`, which is only good as a truth value in this `place`: a quoted literal says one.
    pub(super) fn truth(self, sql: &sql::Expr, place: Position) -> Result<Expr, SqlError> {
        self.fit_truth(sql, place)?;
        Ok(literal::beside(
            self.expr(sql)?,
            &ColumnType::Truth.value_type(),
        ))
    }

    /// `sql` lowered and boxed.
    fn boxed(self, sql: &sql::Expr) -> Result<Box<Expr>, SqlError> {
        self.expr(sql).map(Box::new)
    }

    /// `left op ANY | ALL (array)`: GQL's predicate over a list, which the `cypher` dialect
    /// defines.
    #[cfg(feature = "cypher")]
    fn quantified(
        self,
        (left, test): (&sql::Expr, sql::Test),
        quantity: sql::Quantity,
        array: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        use super::function::{array_of, in_one};
        use leaph_gql::ast::ListQuantifier;
        let (list, declared) = if is_quoted(array) {
            let whole = array_of(self.known(left).beside().unwrap_or_else(text));
            let list = self.of_common(array, Some(&whole))?;
            (list, Some(self.as_deep(array, &whole)))
        } else {
            (self.expr(array)?, self.type_of(array))
        };
        let list = in_one(list, declared.as_ref());
        let each = declared.as_ref().and_then(innermost);
        if !matches!(test, sql::Test::Compare(CmpOp::Eq | CmpOp::Ne)) {
            self.refuse_labels(left)?;
        }
        let left = Box::new(self.of_common(left, each.as_ref())?);
        let right = Box::new(Expr::new(ExprKind::Variable(String::from(EACH))));
        let predicate = match test {
            sql::Test::Compare(op) => ExprKind::Compare { left, op, right },
            sql::Test::Like(case, negation) => like((left, right), None, case, negation),
        };
        Ok(ExprKind::ListPredicate {
            quantifier: match quantity {
                sql::Quantity::Any => ListQuantifier::Any,
                sql::Quantity::All => ListQuantifier::All,
            },
            variable: String::from(EACH),
            list: Box::new(list),
            predicate: Box::new(Expr::new(predicate)),
        })
    }

    /// `expr [NOT] LIKE | ILIKE pattern [ESCAPE escape]`: GQL's string predicate, which the
    /// `cypher` dialect defines.
    #[cfg(feature = "cypher")]
    fn like(
        self,
        expr: &sql::Expr,
        pattern: &sql::Expr,
        escape: Option<&sql::Expr>,
        case: sql::LetterCase,
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let both = (self.boxed(expr)?, self.boxed(pattern)?);
        let escape = escape.map(|escape| self.boxed(escape)).transpose()?;
        Ok(like(both, escape, case, negation))
    }
}

/// Whether the first of two texts is like the second, or is not.
#[cfg(feature = "cypher")]
fn like(
    (expr, pattern): (Box<Expr>, Box<Expr>),
    escape: Option<Box<Expr>>,
    case: sql::LetterCase,
    negation: sql::Negation,
) -> ExprKind {
    use leaph_gql::ast::StringPredicateKind;
    ExprKind::StringPredicate {
        expr,
        kind: match case {
            sql::LetterCase::Sensitive => StringPredicateKind::Like,
            sql::LetterCase::Insensitive => StringPredicateKind::ILike,
        },
        pattern,
        negated: matches!(negation, sql::Negation::Negated),
        escape,
    }
}

/// Whether `value` is read and not computed.
pub(super) fn is_read(value: &Expr) -> bool {
    if let ExprKind::PropertyAccess { expr: inner, .. } = &value.kind {
        return is_read(inner);
    }
    matches!(
        value.kind,
        ExprKind::Variable(_) | ExprKind::Literal(_) | ExprKind::Parameter(_)
    )
}

/// Whether `value` is from `low` to `high`, or the other way round where the ends may be so.
///
/// A column, which an index may be read by, is compared with each. What is computed is computed
/// once where the `cypher` dialect has predicates on lists, as the one element of one: were it
/// written twice, one inside another would be written four times, and so on.
fn between(value: Expr, (low, high): (Expr, Expr), symmetry: sql::Symmetry) -> ExprKind {
    let ordered = |value: Expr, low: Expr, high: Expr| {
        ExprKind::And(
            Box::new(compare(value.clone(), CmpOp::Ge, low)),
            Box::new(compare(value, CmpOp::Le, high)),
        )
    };
    let within = |value: Expr| match symmetry {
        sql::Symmetry::Ordered => ordered(value, low, high),
        sql::Symmetry::Symmetric => {
            let turned = ordered(value.clone(), high.clone(), low.clone());
            let either = [ordered(value, low, high), turned];
            let [one, other] = either.map(|side| Box::new(Expr::new(side)));
            ExprKind::Or(one, other)
        }
    };
    #[cfg(feature = "cypher")]
    if !is_read(&value) {
        let each = Expr::new(ExprKind::Variable(String::from(EACH)));
        return ExprKind::ListPredicate {
            quantifier: leaph_gql::ast::ListQuantifier::Any,
            variable: String::from(EACH),
            list: Box::new(Expr::new(ExprKind::ListLiteral(vec![value]))),
            predicate: Box::new(Expr::new(within(each))),
        };
    }
    within(value)
}

/// `left op right`.
pub(crate) fn compare(left: Expr, op: CmpOp, right: Expr) -> Expr {
    Expr::new(ExprKind::Compare {
        left: Box::new(left),
        op,
        right: Box::new(right),
    })
}

/// `declared` without its `NOT NULL`.
pub(super) fn nullable(declared: &ValueType) -> ValueType {
    if let ValueType::NotNull(inner) = declared {
        return nullable(inner);
    }
    declared.clone()
}

/// The type of the entries of an array that is `declared`.
pub(super) fn entry(declared: &ValueType) -> Option<ValueType> {
    if let ValueType::List { element_type, .. } = declared {
        return Some(nullable(element_type));
    }
    None
}

/// The type of what an array that is `declared` has in all of its dimensions.
pub(super) fn innermost(declared: &ValueType) -> Option<ValueType> {
    iter::successors(entry(declared), entry).last()
}

/// How many arrays are within each other in what is `declared`.
pub(super) fn dimensions(declared: &ValueType) -> usize {
    iter::successors(entry(declared), entry).count()
}

/// Whether what is `declared` is put together with more of its kind.
pub(super) fn is_whole(declared: &ValueType) -> bool {
    matches!(
        declared,
        ValueType::Json
            | ValueType::Bytes { .. }
            | ValueType::List { .. }
            | ValueType::TsVector
            | ValueType::TsQuery
            | ValueType::Vector { .. }
    )
}

/// Whether `sql`, of which this is `known`, says that it is an array.
pub(super) fn is_array(sql: &sql::Expr, known: &Known) -> bool {
    let sql = sql.bare();
    matches!(&sql.kind, sql::ExprKind::Array(_) | sql::ExprKind::Rows(_))
        || matches!(&sql.kind, sql::ExprKind::Function(made) if makes_array(&made.name))
        || matches!(known.declared, Some(ValueType::List { .. }))
}

/// Whether `sql`, of no type of its own, is an array where it is put together with one.
fn says_array(sql: &sql::Expr) -> bool {
    if let sql::ExprKind::Paren(inner) = &sql.kind {
        return says_array(inner);
    }
    let is_open = matches!(
        sql.kind,
        sql::ExprKind::Literal(Value::Null) | sql::ExprKind::Parameter(_)
    );
    is_open || is_quoted(sql)
}

/// Whether `sql` is a quoted literal, whose type is that of what it is used with.
pub(super) fn is_quoted(sql: &sql::Expr) -> bool {
    if let sql::ExprKind::Paren(inner) = &sql.kind {
        return is_quoted(inner);
    }
    matches!(sql.kind, sql::ExprKind::Literal(Value::Text(_)))
}
