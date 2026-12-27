//! What PostgreSQL's operators make of a date and a number of days, or of two dates.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Expr, ExprKind, ValueType};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::type_check::types::is_temporal_vt;

use super::expr::{Scope, is_quoted};
use super::function::call;
use super::known::Known;
use crate::error::SqlError;
use crate::literal;
use crate::syntax::ast as sql;

/// What an operator with a date on either side gives.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dated {
    /// How many days there are from the one on the right to the one on the left.
    Between,
    /// The date on the left so many days later or earlier.
    Moved,
    /// The date on the right so many days later.
    MovedRight,
}

/// What `left op right` gives, if there is a date in it and no interval.
pub(super) fn dated(
    (left, left_known): (&sql::Expr, &Known),
    op: BinaryOp,
    (right, right_known): (&sql::Expr, &Known),
) -> Option<Dated> {
    let is_date = (left_known.is_date(), right_known.is_date());
    match (op, is_date) {
        (BinaryOp::Sub, (true, true)) => Some(Dated::Between),
        (BinaryOp::Sub, (true, false)) if is_quoted(right) => Some(Dated::Between),
        (BinaryOp::Sub, (false, true)) if is_quoted(left) => Some(Dated::Between),
        (BinaryOp::Add | BinaryOp::Sub, (true, false)) if right_known.width.is_some() => {
            Some(Dated::Moved)
        }
        (BinaryOp::Add, (false, true)) if left_known.width.is_some() => Some(Dated::MovedRight),
        _ => None,
    }
}

impl Scope<'_> {
    /// `left op right`, where a date that an interval is added to or taken from is the timestamp
    /// of its midnight, as PostgreSQL has it: GQL keeps it a date.
    pub(super) fn arithmetic(
        self,
        left: &sql::Expr,
        op: BinaryOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let (of_left, of_right) = (self.known(left), self.known(right));
        let (mut from, mut to) = (self.expr(left)?, self.expr(right)?);
        match dated((left, &of_left), op, (right, &of_right)) {
            Some(Dated::Between) => {
                let ends = [from, to].map(|end| literal::beside(end, &ValueType::Date));
                return Ok(call(PostgresFunction::DaysBetween.name(), ends.into()));
            }
            Some(Dated::Moved) => to = days(to),
            Some(Dated::MovedRight) => from = days(from),
            None => {
                if let Some(own) = quoted(left, op, &of_right) {
                    from = literal::beside(from, &own);
                }
                if let Some(own) = quoted(right, op, &of_left) {
                    to = literal::beside(to, &own);
                }
                let is_interval = |of: &Known| of.declared == Some(ValueType::Duration);
                if of_left.is_date() && is_interval(&of_right) {
                    from = midnight(from);
                } else if op == BinaryOp::Add && of_right.is_date() && is_interval(&of_left) {
                    to = midnight(to);
                }
            }
        }
        Ok(ExprKind::BinaryOp {
            left: Box::new(from),
            op,
            right: Box::new(to),
        })
    }
}

/// The interval of so many days as `count` says.
fn days(count: Expr) -> Expr {
    let nothing = Expr::new(ExprKind::Literal(Value::Int64(0)));
    let args = vec![nothing.clone(), nothing.clone(), nothing, count];
    Expr::new(call(PostgresFunction::IntervalOf.name(), args))
}

/// The type of what `op` gives of a date or a time and an interval, of two times or two intervals,
/// of an interval and a number, or of a document and what is taken from it.
pub(super) fn later(
    (left, of_left): (&sql::Expr, Known),
    op: BinaryOp,
    (right, of_right): (&sql::Expr, Known),
) -> Option<ValueType> {
    let interval = ValueType::Duration;
    let quoted = (quoted(left, op, &of_right), quoted(right, op, &of_left));
    let of_left = of_left.declared.or(quoted.0);
    let of_right = of_right.declared.or(quoted.1);
    if of_left == Some(ValueType::Json) {
        return of_left;
    }
    if matches!(op, BinaryOp::Mul | BinaryOp::Div) {
        let is_part = op == BinaryOp::Mul && of_right.as_ref() == Some(&interval);
        return (is_part || of_left.as_ref() == Some(&interval)).then_some(interval);
    }
    let (of_left, of_right) = (of_left?, of_right?);
    let when = match (of_left == interval, of_right == interval) {
        (true, true) => return Some(interval),
        (false, true) => of_left,
        (true, false) if op == BinaryOp::Add => of_right,
        (false, false) if op == BinaryOp::Sub => {
            let is_between = is_temporal_vt(&of_left) && is_temporal_vt(&of_right);
            return is_between.then_some(interval);
        }
        _ => return None,
    };
    if when == ValueType::Date {
        return Some(ValueType::Timestamp);
    }
    is_temporal_vt(&when).then_some(when)
}

/// The type that `sql` is of beside what `other` is known of, if it is a quoted literal: that of
/// the other, or an interval where nothing else is added to it.
fn quoted(sql: &sql::Expr, op: BinaryOp, other: &Known) -> Option<ValueType> {
    if !is_quoted(sql) {
        return None;
    }
    if let Some(number) = other.number_type() {
        return Some(number);
    }
    let other = other.declared.as_ref()?;
    let is_time = is_temporal_vt(other) && *other != ValueType::Date;
    match op {
        BinaryOp::Add | BinaryOp::Sub if *other == ValueType::Duration => Some(other.clone()),
        BinaryOp::Sub if is_time => Some(other.clone()),
        BinaryOp::Add if is_time => Some(ValueType::Duration),
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => None,
    }
}

/// The midnight that `date` starts with.
pub(super) fn midnight(date: Expr) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(date),
        target: ValueType::Timestamp,
    })
}
