//! SQL value expressions as GQL expressions.

use std::cmp::Reverse;

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, CmpOp, Expr, ExprKind, ValueType, WhenClause};
use leaph_gql::json::JsonFunction;
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::token::Span;
use leaph_gql::type_check::types::{is_string_vt, is_temporal_vt};

use super::function::{
    array_of, call, gives_array, gives_one, json, makes_array, result, text, texts, type_given,
};
use super::has_aggregate;
use super::shown::is_written;
use super::subquery::Subqueries;
use super::table::{Column, Sight, Table};
use super::window::{Carrying, Ranked, Windowing, Windows, reads};
use crate::catalog::ColumnType;
use crate::error::{Construct, SqlError};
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
}

/// What an expression that is read of groups of rows has of what there is before.
#[derive(Clone, Copy)]
struct Before<'a> {
    /// Where the subqueries within what is made of the rows of a group are lowered.
    subqueries: &'a Subqueries<'a>,
    /// What is carried of the groups for the subqueries that are asked of each.
    carrying: &'a Carrying<'a>,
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
            ..self
        }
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
                None => Err(SqlError::NoTable {
                    name: qualifier.table.clone(),
                }),
            },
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
        let owner = self.owner(table, column)?;
        let sight = match self.joining {
            Some(place) if place == owner.place() => Sight::Joining,
            Some(_) | None => Sight::Joined,
        };
        let either = owner
            .either(column, self.tables)
            .filter(|_| table.is_none());
        let (read, name) = owner.column(column, sight)?;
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
        let mut candidates = self
            .tables
            .iter()
            .filter(|table| table.may_have(column) && !table.hides(column, self.tables));
        match (candidates.next(), candidates.next()) {
            (Some(table), None) => Ok(table),
            (Some(_), Some(_)) => Err(SqlError::AmbiguousColumn(column.written.clone())),
            (None, _) => {
                let outer = self.outer.and_then(|outer| outer.owner(None, column).ok());
                if let Some(table) = outer.filter(|table| table.may_have(column)) {
                    return Ok(table);
                }
                match self.tables {
                    [table] => Ok(table),
                    _ => Err(SqlError::NoTable {
                        name: column.written.clone(),
                    }),
                }
            }
        }
    }

    /// Every column of the tables. Those that a `USING` has made one are first among those of the
    /// tables that it joins, and once.
    pub(crate) fn all_columns(self) -> Result<Vec<Column>, SqlError> {
        let mut tables: Vec<_> = self.tables.iter().collect();
        tables.sort_by_key(|table| table.place());
        let mut all = Vec::new();
        for table in &tables {
            for mut column in table.all_columns()? {
                let name = sql::Name {
                    folded: column.name.clone(),
                    written: column.name.clone(),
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

    /// `sql` as a condition that only needs to hold: as [`Scope::expr`], except that
    /// `value IN (SELECT …)` and its like become a semi-join, which never has to tell false from
    /// unknown.
    pub(crate) fn condition(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        if let sql::ExprKind::InQuery(value, op, query, sql::Negation::Plain) = &sql.kind {
            let sought = self.sought(value, *op)?;
            return Ok(Expr::new(
                self.subqueries(sql)?.semi_join(sought, query, self)?,
            ));
        }
        self.expr(sql)
    }

    /// `sql` as a subquery of the expression reads it: where that is asked of groups, what is made
    /// of one is carried to it.
    pub(super) fn asked(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        let value = self.expr(sql)?;
        let Some(before) = self.groups else {
            return Ok(value);
        };
        if !has_aggregate(&value) && !reads(&value, &|_| true) {
            return Ok(value);
        }
        if reads(&value, &|name| {
            self.subqueries.is_some_and(|own| own.binds(name))
        }) {
            return Err(SqlError::unsupported(Construct::Subquery, sql.at));
        }
        Ok(before.carrying.read(&value))
    }

    /// `sql` as a GQL expression.
    ///
    /// Each kind is lowered by one of three functions, so that what is in another takes little of
    /// the stack.
    pub(crate) fn expr(self, sql: &sql::Expr) -> Result<Expr, SqlError> {
        if let sql::ExprKind::Column { table, column } = &sql.kind {
            return self.column(table.as_ref(), column).map(|(expr, _)| expr);
        }
        if let Some(kind) = self.operated(sql)? {
            return Ok(Expr::new(kind));
        }
        if let Some(kind) = self.listed(sql)? {
            return Ok(Expr::new(kind));
        }
        self.made(sql).map(Expr::new)
    }

    /// `sql` if it is a value that is given, or what an operator makes of one or two.
    fn operated(self, sql: &sql::Expr) -> Result<Option<ExprKind>, SqlError> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are lowered elsewhere"
        )]
        Ok(Some(match &sql.kind {
            sql::ExprKind::Literal(value) => ExprKind::Literal(value.clone()),
            sql::ExprKind::Parameter(name) => ExprKind::Parameter(name.clone()),
            sql::ExprKind::Paren(inner) => ExprKind::Paren(self.boxed(inner)?),
            sql::ExprKind::Not(inner) => ExprKind::Not(self.boxed(inner)?),
            sql::ExprKind::Unary(op, inner) => ExprKind::UnaryOp {
                op: *op,
                expr: self.boxed(inner)?,
            },
            sql::ExprKind::Binary(left, op, right) => self.binary(left, *op, right)?,
            sql::ExprKind::IsNull(inner, sql::Negation::Plain) => {
                ExprKind::IsNull(self.boxed(inner)?)
            }
            sql::ExprKind::IsNull(inner, sql::Negation::Negated) => {
                ExprKind::IsNotNull(self.boxed(inner)?)
            }
            sql::ExprKind::IsTruth(inner, value, negation) => ExprKind::IsTruth {
                expr: self.boxed(inner)?,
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
                let entries = entries.iter().map(|entry| self.expr(entry));
                ExprKind::ListLiteral(entries.collect::<Result<_, _>>()?)
            }
            sql::ExprKind::InList(inner, list, negation)
                if matches!(inner.kind, sql::ExprKind::Tuple(_)) =>
            {
                self.tuple_in(inner, list, *negation)?
            }
            sql::ExprKind::InList(inner, list, negation) => ExprKind::InList {
                expr: self.boxed(inner)?,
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
                negation,
            } => {
                let ends = (self.beside(low, expr)?, self.beside(high, expr)?);
                // Without a list to hold it, what is computed is written twice.
                #[cfg(not(feature = "cypher"))]
                if expr.any(&|sql| matches!(sql.kind, sql::ExprKind::Between { .. })) {
                    return Err(SqlError::unsupported(Construct::Expression, sql.at));
                }
                let within = between(self.expr(expr)?, ends);
                match negation {
                    sql::Negation::Plain => within,
                    sql::Negation::Negated => ExprKind::Not(Box::new(Expr::new(ExprKind::Paren(
                        Box::new(Expr::new(within)),
                    )))),
                }
            }
            _ => return Ok(None),
        }))
    }

    /// `sql`, which is a call, a cast, a query or the like. What is none of these is no value.
    fn made(self, sql: &sql::Expr) -> Result<ExprKind, SqlError> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "the others are lowered elsewhere, or are no value"
        )]
        Ok(match &sql.kind {
            sql::ExprKind::Function(function) => self.function(function, sql)?,
            sql::ExprKind::Over(over) => self.over(over, sql)?,
            sql::ExprKind::Case {
                operand,
                whens,
                otherwise,
            } => self.case(operand.as_deref(), whens, otherwise.as_deref())?,
            sql::ExprKind::Cast(inner, target) => self.cast(inner, target, sql.at)?,
            sql::ExprKind::Element(array, place) => self.element(array, place)?,
            sql::ExprKind::Exists(query) => self.subqueries(sql)?.exists(query, self)?,
            sql::ExprKind::InQuery(value, op, query, negation) => {
                let sought = self.sought(value, *op)?;
                self.subqueries(sql)?
                    .in_query(&sought, query, *negation, self)?
            }
            sql::ExprKind::Subquery(query) => self.subqueries(sql)?.scalar(query, self)?,
            sql::ExprKind::Rows(query) => self.subqueries(sql)?.array(query, self)?,
            #[cfg(feature = "cypher")]
            sql::ExprKind::Quantified {
                left,
                op,
                quantity,
                array,
            } => self.quantified((left, *op), *quantity, array)?,
            #[cfg(feature = "cypher")]
            sql::ExprKind::Like {
                expr,
                pattern,
                escape,
                case,
                negation,
            } => self.like(expr, pattern, escape.as_deref(), *case, *negation)?,
            _ => return Err(SqlError::unsupported(Construct::Expression, sql.at)),
        })
    }

    /// `left op right`.
    fn binary(
        self,
        left: &sql::Expr,
        op: sql::Operator,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let both = || Ok((self.boxed(left)?, self.boxed(right)?));
        match op {
            sql::Operator::Arithmetic(BinaryOp::Div) => {
                self.postgres(PostgresFunction::Quotient, left, right)
            }
            sql::Operator::Arithmetic(op) => self.arithmetic(left, op, right),
            sql::Operator::Compare(op)
                if [left, right]
                    .iter()
                    .any(|side| matches!(side.kind, sql::ExprKind::Tuple(_))) =>
            {
                self.tuples(left, op, right)
            }
            sql::Operator::Compare(op) => Ok(ExprKind::Compare {
                left: Box::new(self.beside(left, right)?),
                op,
                right: Box::new(self.beside(right, left)?),
            }),
            sql::Operator::Modulo => both().map(|(left, right)| ExprKind::Mod(left, right)),
            sql::Operator::And => both().map(|(left, right)| ExprKind::And(left, right)),
            sql::Operator::Or => both().map(|(left, right)| ExprKind::Or(left, right)),
            sql::Operator::Matches(case) => {
                let function = match case {
                    sql::LetterCase::Sensitive => PostgresFunction::Matches,
                    sql::LetterCase::Insensitive => PostgresFunction::MatchesAnyCase,
                };
                self.postgres(function, left, right)
            }
            sql::Operator::BitAnd => self.postgres(PostgresFunction::BitAnd, left, right),
            sql::Operator::BitOr => self.postgres(PostgresFunction::BitOr, left, right),
            sql::Operator::Concat => self.together(left, right),
            sql::Operator::Json(function) => {
                let mut right = self.expr(right)?;
                if matches!(function, JsonFunction::Extract | JsonFunction::ExtractText) {
                    right = literal::said(right, &texts());
                }
                Ok(json(function, vec![self.expr(left)?, right]))
            }
        }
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

    /// `left op right`, where a date that an interval is added to or taken from is the timestamp
    /// of its midnight, as PostgreSQL has it: GQL keeps it a date.
    fn arithmetic(
        self,
        left: &sql::Expr,
        op: BinaryOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let (mut from, mut to) = (self.expr(left)?, self.expr(right)?);
        if self.is_moved(left, op, right) {
            from = midnight(from);
        } else if op == BinaryOp::Add && self.is_moved(right, op, left) {
            to = midnight(to);
        }
        Ok(ExprKind::BinaryOp {
            left: Box::new(from),
            op,
            right: Box::new(to),
        })
    }

    /// Whether `when op by` is a date and an interval that is added to it or taken from it.
    fn is_moved(self, when: &sql::Expr, op: BinaryOp, by: &sql::Expr) -> bool {
        matches!(op, BinaryOp::Add | BinaryOp::Sub)
            && self.type_of(by) == Some(ValueType::Duration)
            && self.type_of(when) == Some(ValueType::Date)
    }

    /// `CASE [operand] WHEN … THEN … [ELSE …] END`.
    fn case(
        self,
        operand: Option<&sql::Expr>,
        whens: &[(sql::Expr, sql::Expr)],
        otherwise: Option<&sql::Expr>,
    ) -> Result<ExprKind, SqlError> {
        let when_clauses = whens
            .iter()
            .map(|(condition, result)| {
                Ok(WhenClause {
                    span: Span::DUMMY,
                    condition: match operand {
                        Some(operand) => self.beside(condition, operand)?,
                        None => self.expr(condition)?,
                    },
                    result: self.expr(result)?,
                })
            })
            .collect::<Result<_, SqlError>>()?;
        let else_clause = otherwise.map(|e| self.boxed(e)).transpose()?;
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
        Ok(match self.type_of(other) {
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
                return Ok(ExprKind::Concat(left_said, right_said));
            }
        };
        let values = vec![self.beside(left, right)?, self.beside(right, left)?];
        Ok(call(function.name(), values))
    }

    /// Whether `sql` says that it is an array.
    fn is_array(self, sql: &sql::Expr) -> bool {
        if let sql::ExprKind::Paren(inner) = &sql.kind {
            return self.is_array(inner);
        }
        matches!(&sql.kind, sql::ExprKind::Array(_))
            || matches!(&sql.kind, sql::ExprKind::Function(made) if makes_array(&made.name))
            || matches!(self.type_of(sql), Some(ValueType::List { .. }))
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

    /// `array[place]`.
    fn element(self, array: &sql::Expr, place: &sql::Expr) -> Result<ExprKind, SqlError> {
        let mut at = self.expr(place)?;
        if self.is_vector(array) {
            at = Expr::new(ExprKind::BinaryOp {
                left: Box::new(at),
                op: BinaryOp::Add,
                right: Box::new(Expr::new(ExprKind::Literal(Value::Int64(1)))),
            });
        }
        Ok(call(
            PostgresFunction::Element.name(),
            vec![self.expr(array)?, at],
        ))
    }

    /// The type that `sql` says it is of, without whether it may be null: that of a cast, of a
    /// column, or of a date or a time that is so much earlier or later.
    pub(super) fn type_of(self, sql: &sql::Expr) -> Option<ValueType> {
        #[expect(
            clippy::wildcard_enum_match_arm,
            reason = "what else is computed says no type of its own"
        )]
        match &sql.kind {
            sql::ExprKind::Paren(inner) => self.type_of(inner),
            sql::ExprKind::Literal(Value::Duration(..)) => Some(ValueType::Duration),
            sql::ExprKind::Cast(_, target) => Some(nullable(&Self::cast_type(target))),
            sql::ExprKind::Column { table, column } => {
                let owner = self.owner(table.as_ref(), column).ok()?;
                owner.type_of(column).map(nullable)
            }
            sql::ExprKind::Binary(_, sql::Operator::Json(function), _) => result(*function),
            sql::ExprKind::Binary(left, sql::Operator::Concat, right) => {
                let (left_type, right_type) = (self.type_of(left), self.type_of(right));
                let is_text = |own: &Option<ValueType>| own.as_ref().is_some_and(is_string_vt);
                let has_text = is_text(&left_type) || is_text(&right_type);
                if !has_text
                    && let Some(whole) = [&left_type, &right_type]
                        .into_iter()
                        .flatten()
                        .find(|own| is_whole(own))
                {
                    return Some(whole.clone());
                }
                (has_text || is_quoted(left) || is_quoted(right)).then(text)
            }
            sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) => {
                let (left, right) = (self.type_of(left)?, self.type_of(right));
                if left == ValueType::Json {
                    return Some(left);
                }
                let (when, by) = match (right?, op) {
                    (ValueType::Duration, BinaryOp::Add | BinaryOp::Sub) => {
                        (left, ValueType::Duration)
                    }
                    (right, BinaryOp::Add) => (right, left),
                    _ => return None,
                };
                (by == ValueType::Duration && (is_temporal_vt(&when) || when == by))
                    .then(|| moved(when))
            }
            sql::ExprKind::Array(entries) => {
                let named = entries.iter().find_map(|entry| self.type_of(entry));
                let element_type = named.or_else(|| self.widest(entries)).or_else(|| {
                    let is_text = !entries.is_empty() && entries.iter().all(is_quoted);
                    is_text.then(text)
                })?;
                Some(array_of(element_type))
            }
            sql::ExprKind::Element(array, _) => entry(&self.type_of(array)?),
            sql::ExprKind::Function(function) => self.type_given_by(function),
            sql::ExprKind::Over(over) => match Ranked::named(&over.function.name) {
                Some(ranked) => ranked.given().or_else(|| {
                    let mut among = ranked.among(&over.function.args);
                    among.find_map(|value| self.type_of(value))
                }),
                None => self.type_given_by(&over.function),
            },
            sql::ExprKind::Case { whens, .. } => {
                whens.iter().find_map(|(_, result)| self.type_of(result))
            }
            _ => None,
        }
    }

    /// The type of what `function` gives, as [`type_of`](Self::type_of) has it. Of `unnest`, that
    /// is the type of each entry.
    pub(super) fn type_given_by(self, function: &sql::Function) -> Option<ValueType> {
        let first = || match function.args.first()? {
            sql::Argument::Value(first) => self.type_of(first),
            sql::Argument::Star => None,
        };
        match function.name.as_str() {
            "min" | "max" => first(),
            "array_agg" => first().map(array_of),
            name if gives_array(name) => self.array_among(function),
            name if gives_one(name) => function.args.iter().find_map(|argument| match argument {
                sql::Argument::Value(value) => self.type_of(value),
                sql::Argument::Star => None,
            }),
            "unnest" => entry(&first()?),
            "generate_subscripts" => Some(ColumnType::Int4.value_type()),
            name => type_given(name),
        }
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
        (left, op): (&sql::Expr, CmpOp),
        quantity: sql::Quantity,
        array: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        use leaph_gql::ast::ListQuantifier;
        let left = self.boxed(left)?;
        let right = Box::new(Expr::new(ExprKind::Variable(String::from(EACH))));
        Ok(ExprKind::ListPredicate {
            quantifier: match quantity {
                sql::Quantity::Any => ListQuantifier::Any,
                sql::Quantity::All => ListQuantifier::All,
            },
            variable: String::from(EACH),
            list: self.boxed(array)?,
            predicate: Box::new(Expr::new(ExprKind::Compare { left, op, right })),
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
        use leaph_gql::ast::StringPredicateKind;
        Ok(ExprKind::StringPredicate {
            expr: self.boxed(expr)?,
            kind: match case {
                sql::LetterCase::Sensitive => StringPredicateKind::Like,
                sql::LetterCase::Insensitive => StringPredicateKind::ILike,
            },
            pattern: self.boxed(pattern)?,
            negated: matches!(negation, sql::Negation::Negated),
            escape: escape.map(|escape| self.boxed(escape)).transpose()?,
        })
    }
}

/// Whether `value` is read and not computed.
pub(super) fn is_read(value: &Expr) -> bool {
    if let ExprKind::Paren(inner) | ExprKind::PropertyAccess { expr: inner, .. } = &value.kind {
        return is_read(inner);
    }
    matches!(
        value.kind,
        ExprKind::Variable(_) | ExprKind::Literal(_) | ExprKind::Parameter(_)
    )
}

/// Whether `value` is from `low` to `high`.
///
/// A column, which an index may be read by, is compared with each. What is computed is computed
/// once where the `cypher` dialect has predicates on lists, as the one element of one: were it
/// written twice, one inside another would be written four times, and so on.
fn between(value: Expr, (low, high): (Expr, Expr)) -> ExprKind {
    let within = |value: Expr| {
        ExprKind::And(
            Box::new(compare(value.clone(), CmpOp::Ge, low)),
            Box::new(compare(value, CmpOp::Le, high)),
        )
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

/// Whether what is `declared` is put together with more of its kind.
fn is_whole(declared: &ValueType) -> bool {
    matches!(
        declared,
        ValueType::Json | ValueType::Bytes { .. } | ValueType::List { .. }
    )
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
fn is_quoted(sql: &sql::Expr) -> bool {
    if let sql::ExprKind::Paren(inner) = &sql.kind {
        return is_quoted(inner);
    }
    matches!(sql.kind, sql::ExprKind::Literal(Value::Text(_)))
}

/// What a `when` is that an interval is added to.
fn moved(when: ValueType) -> ValueType {
    if when == ValueType::Date {
        return ValueType::Timestamp;
    }
    when
}

/// The midnight that `date` starts with.
pub(super) fn midnight(date: Expr) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(date),
        target: ValueType::Timestamp,
    })
}
