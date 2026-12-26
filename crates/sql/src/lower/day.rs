//! What PostgreSQL's operators make of a date and a number of days, or of two dates.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Expr, ExprKind, ValueType};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::type_check::types::is_temporal_vt;

use super::expr::{Scope, is_quoted};
use super::function::call;
use super::shown::wider;
use crate::catalog::ColumnType;
use crate::error::SqlError;
use crate::literal;
use crate::syntax::ast as sql;

/// What is known of the type of a value.
#[derive(Clone, Default)]
pub(super) struct Known {
    /// The type that it says it is of, as [`Scope::type_of`] has it.
    pub(super) declared: Option<ValueType>,
    /// The type of the integer that it is, as [`Scope::width`] has it.
    pub(super) width: Option<ValueType>,
}

/// What an operator with a date on either side gives.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dated {
    /// How many days there are from the one on the right to the one on the left.
    Between,
    /// The date on the left so many days later or earlier.
    Moved,
    /// The date on the right so many days later.
    MovedRight,
}

impl Known {
    /// Whether it says that it is a date.
    fn is_date(&self) -> bool {
        self.declared == Some(ValueType::Date)
    }
}

/// What `left op right` gives, if there is a date in it and no interval.
fn dated(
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
    /// What is known of the type of `sql`.
    ///
    /// Of what an operator gives, both sides are looked at once for both: were they for each, one
    /// in another would be twice, and so on.
    pub(super) fn known(self, sql: &sql::Expr) -> Known {
        if let sql::ExprKind::Paren(inner) = &sql.kind {
            return self.known(inner);
        }
        let sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) = &sql.kind else {
            return Known {
                declared: self.type_of(sql),
                width: self.width(sql),
            };
        };
        let (of_left, of_right) = (self.known(left), self.known(right));
        match dated((left, &of_left), *op, (right, &of_right)) {
            Some(Dated::Between) => {
                let count = Some(ColumnType::Int4.value_type());
                return Known {
                    declared: count.clone(),
                    width: count,
                };
            }
            Some(Dated::Moved | Dated::MovedRight) => {
                return Known {
                    declared: Some(ValueType::Date),
                    width: None,
                };
            }
            None => {}
        }
        let is_null = |side: &sql::Expr| matches!(side.kind, sql::ExprKind::Literal(Value::Null));
        let width = match (of_left.width, of_right.width) {
            (Some(one), Some(other)) => wider(one, other),
            (Some(one), None) if is_null(right) => Some(one),
            (None, Some(other)) if is_null(left) => Some(other),
            _ => None,
        };
        Known {
            declared: later((of_left.declared, of_right.declared), *op),
            width,
        }
    }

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

/// The type of what `op` gives of a date or a time and an interval, or of two intervals, or of a
/// document and what is taken from it.
fn later((left, right): (Option<ValueType>, Option<ValueType>), op: BinaryOp) -> Option<ValueType> {
    let left = left?;
    if left == ValueType::Json {
        return Some(left);
    }
    let (when, by) = match (right?, op) {
        (ValueType::Duration, BinaryOp::Add | BinaryOp::Sub) => (left, ValueType::Duration),
        (right, BinaryOp::Add) => (right, left),
        _ => return None,
    };
    if by != ValueType::Duration || !(is_temporal_vt(&when) || when == by) {
        return None;
    }
    Some(if when == ValueType::Date {
        ValueType::Timestamp
    } else {
        when
    })
}

/// The midnight that `date` starts with.
pub(super) fn midnight(date: Expr) -> Expr {
    Expr::new(ExprKind::Cast {
        expr: Box::new(date),
        target: ValueType::Timestamp,
    })
}
