//! Windows and subqueries over groups of rows: the groups are made first, in a call of their own, and carried
//! out of it is what is read of them.

use std::cell::{OnceCell, RefCell};

use leaph_gql::Value;
use leaph_gql::ast::{Expr, ExprKind, OrderByClause, ReturnItem, WindowFunction};
use leaph_gql_planner::map_immediate_children_expr;

use super::super::expr::EACH;
use super::super::tally::Tally;
use super::super::{Asked, Grouped, return_item, variable};
use super::{Windows, is_own, reads};
use crate::error::SqlError;

/// What is carried out of the call that makes the groups, by the number of the variable that it is
/// bound to.
pub(in crate::lower) struct Carrying<'a> {
    /// What numbers the call.
    tally: &'a Tally,
    /// The number of the call, once something is carried.
    n: OnceCell<usize>,
    /// What is.
    values: RefCell<Vec<Expr>>,
}

impl<'a> Carrying<'a> {
    /// Nothing yet, of a call that `tally` numbers.
    pub(in crate::lower) const fn of(tally: &'a Tally) -> Self {
        Self {
            tally,
            n: OnceCell::new(),
            values: RefCell::new(Vec::new()),
        }
    }

    /// `value` as it is read after the call.
    pub(in crate::lower) fn read(&self, value: &Expr) -> Expr {
        let mut values = self.values.borrow_mut();
        let known = values.iter().position(|known| known == value);
        let place = known.unwrap_or_else(|| {
            values.push(value.clone());
            values.len().saturating_sub(1)
        });
        variable(self.name(place))
    }

    /// What the call returns: each value that is carried, and one at least.
    pub(in crate::lower) fn items(&self) -> Vec<ReturnItem> {
        let mut values = self.values.take();
        if values.is_empty() {
            let one = ExprKind::Literal(Value::Int64(1));
            values.push(Expr::new(one));
        }
        let values = values.into_iter().enumerate();
        values
            .map(|(place, value)| return_item(value, self.name(place)))
            .collect()
    }

    /// The variable that value `place` is bound to.
    fn name(&self, place: usize) -> String {
        let n = self.n.get_or_init(|| self.tally.take());
        format!("__g{n}_{place}")
    }
}

/// What is read of groups after the call that makes them.
pub(in crate::lower) struct Carried<'a> {
    /// The groups.
    grouped: &'a Grouped<'a>,
    /// What is asked of them, and carried for that.
    asked: &'a Asked<'a>,
}

impl<'a> Carried<'a> {
    /// What is read of `grouped`, which is `asked` this.
    pub(in crate::lower) fn of(
        grouped: &'a Grouped<'a>,
        asked: &'a Asked<'a>,
    ) -> Result<Self, SqlError> {
        let values = asked.carrying.values.borrow();
        values.iter().try_for_each(|value| grouped.check(value))?;
        Ok(Self { grouped, asked })
    }

    /// `expr` as it is read after the call: what of it is of a group is carried.
    pub(in crate::lower) fn read(&self, expr: &Expr) -> Result<Expr, SqlError> {
        let asked = self.asked;
        let is_asked = |name: &str| asked.having.binds(name) || asked.after.binds(name);
        let is_later = |name: &str| is_own(name) || name == EACH || is_asked(name);
        if !self.grouped.is_key(expr) && reads(expr, &is_later) {
            return self.within(expr);
        }
        if !self.grouped.is_of_group(expr) {
            return Ok(expr.clone());
        }
        self.grouped.check(expr)?;
        Ok(self.asked.carrying.read(expr))
    }

    /// The same of what `expr` is made of.
    fn within(&self, expr: &Expr) -> Result<Expr, SqlError> {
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
        &self,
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
    pub(in crate::lower) fn windowed(&self, windows: &mut Windows<'_>) -> Result<(), SqlError> {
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
}
