//! Calls of functions that do something to a table.
//!
//! What such a function does is done between what comes before the call and what comes after it, so
//! each call is a step of its own, and a name that has what it gives stands in its place. Where
//! only one way of an expression is gone (`CASE`, `AND`, `OR`, `COALESCE`), the steps go that way
//! too: what is not reached does nothing.

use std::sync::Arc;

use leaph_gql::ast::CmpOp;

use super::super::selected;
use super::{Path, Writing, either, expr, no, null, read, yes};
use crate::error::{Construct, Location, SqlError};
use crate::routine::Row;
use crate::syntax::ast::{
    CALLED, Called, DerivedRows, Expr, ExprKind, Gains, Negation, Operator, Query, SelectItem,
    Step, TableSource,
};

/// Of what only a part is computed, each of which depends on what came before.
#[derive(Clone, Copy)]
enum Forked {
    Case,
    /// The left is computed first, and the right unless the left is this already.
    Either(Joint),
    Coalesce,
}

/// `AND` or `OR`.
#[derive(Clone, Copy)]
enum Joint {
    And,
    Or,
}

/// Whether `value` does something to a table, outside of subqueries.
pub(in super::super) fn is_writing(value: &Expr) -> bool {
    value.any(&|one| matches!(&one.kind, ExprKind::Routine(call) if call.writes()))
}

/// Whether a query is asked for it.
pub(in crate::syntax::parser) const fn is_query(value: &Expr) -> bool {
    matches!(
        value.kind,
        ExprKind::Exists(_) | ExprKind::InQuery(..) | ExprKind::Subquery(_) | ExprKind::Rows(_)
    )
}

/// How `value` is parted, if it is.
fn forked(value: &Expr) -> Option<Forked> {
    #[expect(
        clippy::wildcard_enum_match_arm,
        reason = "all of any other is computed"
    )]
    match &value.kind {
        ExprKind::Case { .. } => Some(Forked::Case),
        ExprKind::Binary(_, Operator::And, _) => Some(Forked::Either(Joint::And)),
        ExprKind::Binary(_, Operator::Or, _) => Some(Forked::Either(Joint::Or)),
        ExprKind::Function(function) if function.name == "coalesce" => Some(Forked::Coalesce),
        _ => None,
    }
}

/// What was in the place of `value`, which is NULL from then on.
fn taken(value: &mut Expr) -> Expr {
    let nothing = null(value.at);
    std::mem::replace(value, nothing)
}

/// `value IS NULL`
fn is_null(value: Expr) -> Expr {
    let at = value.at;
    expr(ExprKind::IsNull(Box::new(value), Negation::Plain), at)
}

impl Writing {
    /// Has it do nothing unless it is called, `at` the place of its text: whatever calls it says
    /// whether it is. The rows that it gives all come to one list.
    pub(in super::super) fn wait(&mut self, at: Location) {
        self.path = Path::Where(CALLED.to_owned());
        if self.gives.is_some() {
            self.list = Some(self.named(null(at), None));
        }
    }

    /// Does what the calls in `values` do, in their order, and has names stand for them.
    pub(in super::super) fn call_in(&mut self, values: &mut [&mut Expr]) -> Result<(), SqlError> {
        if !values.iter().any(|value| is_writing(value)) {
            return Ok(());
        }
        for value in &mut *values {
            self.ask_first(value);
        }
        self.each(values.iter_mut().map(|value| &mut **value).collect())
    }

    /// Asks for what the queries in `value` have before any function is called, as they do not see
    /// what that does.
    fn ask_first(&mut self, value: &mut Expr) {
        if is_query(value) && !is_writing(value) {
            self.settle(value);
            return;
        }
        if forked(value).is_some() && !is_writing(value) {
            if value.any(&is_query) {
                self.settle(value);
            }
            return;
        }
        let is_forked = forked(value).is_some();
        let children = value.children_mut().into_iter();
        // Whether the others are asked for is not known yet.
        for child in children.take(if is_forked { 1 } else { usize::MAX }) {
            self.ask_first(child);
        }
    }

    /// Computes `value` here.
    fn settle(&mut self, value: &mut Expr) {
        if let ExprKind::Tuple(entries) = &mut value.kind {
            for entry in entries {
                self.settle(entry);
            }
            return;
        }
        let _name = self.settled(value);
    }

    /// The same of one that has a name then.
    fn settled(&mut self, value: &mut Expr) -> String {
        let at = value.at;
        let name = self.once(taken(value));
        *value = read(&name, at);
        name
    }

    /// Calls what is called in `values`, all of which are computed in this order.
    fn each(&mut self, values: Vec<&mut Expr>) -> Result<(), SqlError> {
        let last = values.iter().rposition(|value| is_writing(value));
        for (place, value) in values.into_iter().enumerate() {
            self.lift(value)?;
            if last.is_some_and(|last| place < last) && value.has_call() {
                self.settle(value);
            }
        }
        Ok(())
    }

    /// Calls what is called in `value`.
    fn lift(&mut self, value: &mut Expr) -> Result<(), SqlError> {
        if !is_writing(value) {
            return Ok(());
        }
        let at = value.at;
        if is_query(value) || matches!(value.kind, ExprKind::Over(_)) {
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        if let Some(forked) = forked(value) {
            let all = self.path.clone();
            match forked {
                Forked::Case => self.lift_case(value)?,
                Forked::Either(operator) => self.lift_either(value, operator)?,
                Forked::Coalesce => self.lift_first(value.children_mut())?,
            }
            self.path = all;
            return Ok(());
        }
        self.each(value.children_mut())?;
        if matches!(&value.kind, ExprKind::Routine(call) if call.writes())
            && let ExprKind::Routine(call) = taken(value).kind
        {
            let name = self.name();
            self.call(call, Gains::Value(name.clone()), at)?;
            *value = read(&name, at);
        }
        Ok(())
    }

    /// Calls the function of `call`, which is `at` this place, where the path leads.
    fn call(&mut self, call: Box<Called>, gives: Gains, at: Location) -> Result<(), SqlError> {
        if self.is_guarded() {
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        let path = match &self.path {
            Path::Always => None,
            Path::Where(path) => Some(path.clone()),
            Path::Never => {
                let (Gains::Value(name) | Gains::Rows(name)) = gives;
                self.put(&name, None, null(at));
                return Ok(());
            }
        };
        self.steps.push(Step::Call { path, call, gives });
        Ok(())
    }

    /// The same of `value` where `holds` holds: what is given is where it does not.
    fn lift_where(&mut self, holds: Expr, value: &mut Expr) -> Result<Path, SqlError> {
        let rest = self.part(holds);
        self.call_in(&mut [value])?;
        Ok(rest)
    }

    /// The same of `CASE`.
    fn lift_case(&mut self, value: &mut Expr) -> Result<(), SqlError> {
        let ExprKind::Case {
            operand,
            whens,
            otherwise,
        } = &mut value.kind
        else {
            return Ok(());
        };
        if let Some(mut sought) = operand.take() {
            self.call_in(&mut [&mut sought])?;
            let (name, at) = (self.settled(&mut sought), sought.at);
            for when in &mut *whens {
                let (left, right) = (Box::new(read(&name, at)), Box::new(taken(&mut when.test)));
                let equals = ExprKind::Binary(left, Operator::Compare(CmpOp::Eq), right);
                when.test = expr(equals, when.at);
            }
        }
        for when in whens {
            self.call_in(&mut [&mut when.test])?;
            let holds = self.settled(&mut when.test);
            self.path = self.lift_where(read(&holds, when.at), &mut when.result)?;
        }
        if let Some(otherwise) = otherwise {
            self.call_in(&mut [otherwise])?;
        }
        Ok(())
    }

    /// The same of `AND` or `OR`.
    fn lift_either(&mut self, value: &mut Expr, operator: Joint) -> Result<(), SqlError> {
        let ExprKind::Binary(left, _, right) = &mut value.kind else {
            return Ok(());
        };
        self.call_in(&mut [left])?;
        if !is_writing(right) {
            return Ok(());
        }
        let at = left.at;
        let left = self.settled(left);
        let left = || read(&left, at);
        let holds = match operator {
            Joint::And => either(is_null(left()), yes(at), left()),
            Joint::Or => either(left(), no(at), yes(at)),
        };
        let _rest = self.lift_where(holds, right)?;
        Ok(())
    }

    /// The same of `values`, each of which is only computed if all before it are NULL.
    fn lift_first(&mut self, values: Vec<&mut Expr>) -> Result<(), SqlError> {
        let last = values.iter().rposition(|value| is_writing(value));
        for (place, value) in values.into_iter().enumerate() {
            self.call_in(&mut [&mut *value])?;
            if last.is_some_and(|last| place < last) {
                let name = self.settled(value);
                let _rest = self.part(is_null(read(&name, value.at)));
            }
        }
        Ok(())
    }

    /// Does what the calls in `query` do, before it is asked: those of one that reads no table, and
    /// that of a function whose rows it reads first.
    pub(in super::super) fn call_in_query(&mut self, query: &mut Query) -> Result<(), SqlError> {
        if query.values().is_some() {
            return self.call_in_values(query);
        }
        let is_seeing = query.exprs().any(|expr| expr.any(&is_query));
        let is_beside = query.from.iter().any(|item| !item.joins.is_empty());
        let is_beside = is_beside || query.from.len() > 1;
        let Some(first) = query.from.first_mut().map(|item| &mut item.first) else {
            return Ok(());
        };
        let (at, alias) = (first.at, first.alias.clone());
        let TableSource::Derived { rows, .. } = &mut first.source else {
            return Ok(());
        };
        let DerivedRows::Routine(call) = rows else {
            return Ok(());
        };
        if !call.writes() {
            return Ok(());
        }
        if is_beside || is_seeing {
            // Nothing else that it reads is to see what is done.
            return Err(SqlError::unsupported(Construct::Function, at));
        }
        let [way] = call.ways.as_slice() else {
            return Err(SqlError::unsupported(Construct::Function, at));
        };
        let called = alias.unwrap_or_else(|| call.function.name.clone());
        let columns = way.program().and_then(|program| program.rows.clone());
        let mut args: Vec<_> = call.function.exprs_mut().collect();
        self.call_in(&mut args)?;
        let name = self.name();
        let (gives, instead) = if let Some(mut columns) = columns {
            for (column, _) in &mut columns {
                if column.is_empty() {
                    column.clone_from(&called);
                }
            }
            (
                Gains::Rows(name.clone()),
                DerivedRows::Listed(name, columns),
            )
        } else {
            let own = match way.routine.returns().row() {
                Row::Columns(columns) => columns.first().map(|(name, _)| name.clone()),
                Row::Value(_) | Row::Table(_) | Row::Void | Row::Trigger => None,
            };
            let item = SelectItem::Expr {
                expr: read(&name, at),
                alias: Some(own.unwrap_or(called)),
            };
            let query = selected(vec![item], Vec::new(), at);
            (Gains::Value(name), DerivedRows::Query(Arc::from(query)))
        };
        let DerivedRows::Routine(call) = std::mem::replace(rows, instead) else {
            return Ok(());
        };
        self.call(call, gives, at)
    }

    /// The same of one that reads no table.
    fn call_in_values(&mut self, query: &mut Query) -> Result<(), SqlError> {
        let items = query.items.iter().filter_map(SelectItem::expr);
        if !items.chain(&query.filter).any(is_writing) {
            return Ok(());
        }
        let all = self.path.clone();
        if let Some(holds) = &mut query.filter {
            self.call_in(&mut [holds])?;
            let name = self.settled(holds);
            let _rest = self.part(read(&name, holds.at));
        }
        let items = query.items.iter_mut().filter_map(|item| match item {
            SelectItem::Expr { expr, .. } => Some(expr),
            SelectItem::Star | SelectItem::TableStar(_) => None,
        });
        let mut items: Vec<_> = items.collect();
        self.call_in(&mut items)?;
        self.path = all;
        Ok(())
    }
}
