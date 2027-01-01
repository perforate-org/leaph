//! What PostgreSQL's operators make of a date and a number of days, or of two dates.

use leaph_gql::Value;
use leaph_gql::ast::{BinaryOp, Expr, ExprKind, UnaryOp, ValueType};
use leaph_gql::postgres::PostgresFunction;
use leaph_gql::type_check::types::is_temporal_vt;

use super::expr::{Scope, is_quoted};
use super::function::{call, float};
use super::known::{Known, known_reckoned};
use super::overloaded;
use crate::error::SqlError;
use crate::literal;
use crate::literal::is_moment;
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
        (BinaryOp::Sub, (true, false)) if is_open(right) => Some(Dated::Between),
        (BinaryOp::Sub, (false, true)) if is_open(left) => Some(Dated::Between),
        (BinaryOp::Add | BinaryOp::Sub, (true, false)) if right_known.width.is_some() => {
            Some(Dated::Moved)
        }
        (BinaryOp::Add, (false, true)) if left_known.width.is_some() => Some(Dated::MovedRight),
        _ => None,
    }
}

/// Whether nothing tells the type of `sql`, so that it is that of what it is used with.
fn is_open(sql: &sql::Expr) -> bool {
    if let sql::ExprKind::Paren(inner) = &sql.kind {
        return is_open(inner);
    }
    is_quoted(sql) || matches!(sql.kind, sql::ExprKind::Parameter(_))
}

/// Which side of an operator is a time of day that is added to a date or a timestamp, taken from
/// one or from an interval, or multiplied: it is then how long it is after midnight.
#[derive(Clone, Copy)]
pub(super) enum Clocked {
    /// The one on the left.
    Left,
    /// The one on the right.
    Right,
}

/// Whether it is a time of day without a zone that `known` is of.
pub(super) fn is_clock(known: &Known) -> bool {
    matches!(
        known.declared,
        Some(ValueType::Time | ValueType::LocalTime { .. })
    )
}

/// Whether it is an interval that `known` is of.
pub(super) fn is_interval(known: &Known) -> bool {
    known.declared == Some(ValueType::Duration)
}

/// Which side of `left op right` is such a time, if one is.
pub(super) fn clocked(left: &Known, op: BinaryOp, right: &Known) -> Option<Clocked> {
    let is_day = |of: &Known| {
        let is_day = |of: &ValueType| {
            matches!(
                of,
                ValueType::Date | ValueType::Timestamp | ValueType::LocalDateTime { .. }
            ) || is_moment(of)
        };
        of.declared.as_ref().is_some_and(is_day)
    };
    match op {
        BinaryOp::Add | BinaryOp::Sub if is_clock(right) && is_day(left) => Some(Clocked::Right),
        BinaryOp::Sub if is_clock(right) && is_interval(left) => Some(Clocked::Right),
        BinaryOp::Add if is_clock(left) && is_day(right) => Some(Clocked::Left),
        BinaryOp::Mul | BinaryOp::Div if is_clock(left) && right.number_type().is_some() => {
            Some(Clocked::Left)
        }
        BinaryOp::Mul if left.number_type().is_some() && is_clock(right) => Some(Clocked::Right),
        BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div => None,
    }
}

/// What is known of both sides once the one that is `clocked` is an interval.
pub(super) fn lasting(clocked: Option<Clocked>, left: Known, right: Known) -> (Known, Known) {
    let interval = Known {
        declared: Some(ValueType::Duration),
        width: None,
    };
    match clocked {
        Some(Clocked::Left) => (interval, right),
        Some(Clocked::Right) => (left, interval),
        None => (left, right),
    }
}

impl Scope<'_> {
    /// `left op right`, where a date that an interval is added to or taken from is the timestamp
    /// of its midnight, as PostgreSQL has it: GQL keeps it a date.
    ///
    /// Chains may be long, and are followed without going deeper.
    pub(super) fn arithmetic(
        self,
        left: &sql::Expr,
        op: BinaryOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        let mut links = vec![(left, op, right)];
        let mut first = left;
        while let sql::ExprKind::Binary(left, sql::Operator::Arithmetic(op), right) = &first.kind
            && *op != BinaryOp::Div
        {
            links.push((left, *op, right));
            first = left;
        }
        self.refuse_row(first)?;
        let (mut known, mut made) = (self.known(first), self.expr(first)?);
        for (left, op, right) in links.into_iter().rev() {
            self.refuse_row(right)?;
            let of_right = self.known(right);
            let of_both = known_reckoned((left, known.clone()), op, (right, of_right.clone()));
            let right = (right, of_right, self.expr(right)?);
            made = Expr::new(reckoned((left, known, made), op, right));
            if matches!(made.kind, ExprKind::BinaryOp { .. }) {
                made = held(made, &of_both);
            }
            known = of_both;
        }
        Ok(made.kind)
    }
}

/// What an operator makes, `made`, of which this is `known`: an integer that its type has no room
/// for is refused, where GQL goes on with a wider one.
pub(super) fn held(made: Expr, known: &Known) -> Expr {
    match &known.width {
        Some(width) => literal::cast(made, width.clone()),
        None => made,
    }
}

/// `left op right`, each what it is written as, what is known of it and the expression that it is.
fn reckoned(
    (left, of_left, mut from): (&sql::Expr, Known, Expr),
    op: BinaryOp,
    (right, of_right, mut to): (&sql::Expr, Known, Expr),
) -> ExprKind {
    if let Some(made) = overloaded::reckoned((&from, &of_left), op, (&to, &of_right)) {
        return made;
    }
    let clocked = clocked(&of_left, op, &of_right);
    match clocked {
        Some(Clocked::Left) => from = since_midnight(from),
        Some(Clocked::Right) => to = since_midnight(to),
        None => {}
    }
    let (of_left, of_right) = lasting(clocked, of_left, of_right);
    match dated((left, &of_left), op, (right, &of_right)) {
        Some(Dated::Between) => {
            let ends = [from, to].map(|end| {
                if matches!(end.kind, ExprKind::Parameter(_)) {
                    literal::cast(end, ValueType::Date)
                } else {
                    literal::beside(end, &ValueType::Date)
                }
            });
            return call(PostgresFunction::DaysBetween.name(), ends.into());
        }
        Some(Dated::Moved) => {
            if op == BinaryOp::Sub {
                to = Expr::new(ExprKind::UnaryOp {
                    op: UnaryOp::Neg,
                    expr: Box::new(to),
                });
            }
            return call(PostgresFunction::DaysLater.name(), vec![from, to]);
        }
        Some(Dated::MovedRight) => {
            return call(PostgresFunction::DaysLater.name(), vec![to, from]);
        }
        None => {
            if let Some(own) = quoted(left, op, &of_right) {
                from = literal::beside(from, &own);
            }
            if let Some(own) = quoted(right, op, &of_left) {
                to = literal::beside(to, &own);
            }
            if of_left.is_date() && is_interval(&of_right) {
                from = midnight(from);
            } else if op == BinaryOp::Add && of_right.is_date() && is_interval(&of_left) {
                to = midnight(to);
            }
        }
    }
    ExprKind::BinaryOp {
        left: Box::new(from),
        op,
        right: Box::new(to),
    }
}

/// How long `time` is after midnight.
pub(super) fn since_midnight(time: Expr) -> Expr {
    let midnight = Expr::new(ExprKind::Literal(Value::LocalTime(0)));
    Expr::new(ExprKind::BinaryOp {
        left: Box::new(time),
        op: BinaryOp::Sub,
        right: Box::new(midnight),
    })
}

/// The time of day so long after midnight as `interval` says, whole days left out.
pub(super) fn after_midnight(interval: Expr) -> Expr {
    let midnight = Expr::new(ExprKind::Literal(Value::LocalTime(0)));
    Expr::new(ExprKind::BinaryOp {
        left: Box::new(midnight),
        op: BinaryOp::Add,
        right: Box::new(interval),
    })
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
/// the other, or an interval where nothing else is added to it, or how many times as long one is.
pub(super) fn quoted(sql: &sql::Expr, op: BinaryOp, other: &Known) -> Option<ValueType> {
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
        BinaryOp::Mul | BinaryOp::Div if *other == ValueType::Duration => Some(float()),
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
