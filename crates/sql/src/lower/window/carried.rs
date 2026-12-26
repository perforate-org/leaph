//! Windows over groups of rows: the groups are made first, in a call of their own, and carried
//! out of it is what is read of them.

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, OrderByClause, ReturnItem, WindowFunction};
use leaph_gql_planner::map_immediate_children_expr;

use super::super::expr::EACH;
use super::super::{Grouped, return_item, variable};
use super::{Windows, is_own, reads};
use crate::error::SqlError;

/// What is carried out of the call that makes the groups.
pub(in crate::lower) struct Carried<'a> {
    /// The groups.
    grouped: &'a Grouped<'a>,
    /// The number of the call.
    n: usize,
    /// What is carried, by the number of the variable that it is bound to.
    values: Vec<Expr>,
}

impl<'a> Carried<'a> {
    /// Nothing yet of `grouped`, which call `n` makes.
    pub(in crate::lower) const fn of(grouped: &'a Grouped<'a>, n: usize) -> Self {
        Self {
            grouped,
            n,
            values: Vec::new(),
        }
    }

    /// `expr` as it is read after the call: what of it is of a group is carried.
    fn read(&mut self, expr: &Expr) -> Result<Expr, SqlError> {
        let is_later = |name: &str| is_own(name) || name == EACH;
        if !self.grouped.is_key(expr) && reads(expr, &is_later) {
            return self.within(expr);
        }
        if !self.grouped.is_of_group(expr) {
            return Ok(expr.clone());
        }
        self.grouped.check(expr)?;
        let known = self.values.iter().position(|value| value == expr);
        let place = known.unwrap_or_else(|| {
            self.values.push(expr.clone());
            self.values.len().saturating_sub(1)
        });
        Ok(variable(self.name(place)))
    }

    /// The same of what `expr` is made of.
    fn within(&mut self, expr: &Expr) -> Result<Expr, SqlError> {
        let mut refused = None;
        let made = map_immediate_children_expr(expr, |child| {
            self.read(child).unwrap_or_else(|error| {
                let _first = refused.get_or_insert(error);
                child.clone()
            })
        });
        refused.map_or(Ok(made), Err)
    }

    /// Reads `items` and `order_by` after the call. A key that is the name of an item stays.
    pub(in crate::lower) fn returned(
        &mut self,
        items: &mut [ReturnItem],
        order_by: Option<&mut OrderByClause>,
    ) -> Result<(), SqlError> {
        for key in order_by.into_iter().flat_map(|order| &mut order.items) {
            if !super::super::names_one(items, &key.expr) {
                key.expr = self.read(&key.expr)?;
            }
        }
        for item in items {
            item.expr = self.read(&item.expr)?;
        }
        Ok(())
    }

    /// The same of what `windows` are of.
    pub(in crate::lower) fn windowed(&mut self, windows: &mut Windows<'_>) -> Result<(), SqlError> {
        for statement in windows.statements.get_mut() {
            for key in &mut statement.partition_by {
                *key = self.read(key)?;
            }
            let order_by = statement.order_by.iter_mut();
            for key in order_by.flat_map(|order| &mut order.items) {
                key.expr = self.read(&key.expr)?;
            }
            for item in &mut statement.items {
                item.function = if let WindowFunction::Aggregate(aggregate) = &item.function {
                    WindowFunction::Aggregate(self.within(aggregate)?)
                } else {
                    let same = |aggregate: &Expr| Ok(aggregate.clone());
                    item.function.try_map(|expr| self.read(expr), same)?
                };
            }
        }
        Ok(())
    }

    /// What the call returns: each value that is carried, and one at least.
    pub(in crate::lower) fn into_items(mut self) -> Vec<ReturnItem> {
        if self.values.is_empty() {
            let one = ExprKind::Literal(Value::Int64(1));
            self.values.push(Expr::new(one));
        }
        let values = std::mem::take(&mut self.values).into_iter().enumerate();
        values
            .map(|(place, value)| return_item(value, self.name(place)))
            .collect()
    }

    /// The variable that value `place` is bound to.
    fn name(&self, place: usize) -> String {
        format!("__g{}_{place}", self.n)
    }
}
