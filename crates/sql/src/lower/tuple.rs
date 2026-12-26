//! Several values that are compared as one: `(a, b) < (c, d)`, and whether two are the same.

use leaph_gql::Value;
use leaph_gql::ast::{CmpOp, Expr, ExprKind};
use leaph_gql::chain::balanced;
use leaph_gql::postgres::PostgresFunction;

use super::expr::{Scope, compare, is_read};
use super::function::call;

use crate::error::{Construct, SqlError};
use crate::syntax::ast as sql;

/// What is looked for among the rows of a subquery: `values op ANY (SELECT …)`.
pub(super) struct Sought {
    values: Vec<Expr>,
    op: CmpOp,
}

impl Sought {
    /// How many values a row is to have.
    pub(super) const fn width(&self) -> usize {
        self.values.len()
    }

    /// Whether the row of `items` is one of those looked for. An index may find a row by an item
    /// that is on the left.
    pub(super) fn is_met_by(&self, items: Vec<Expr>) -> Expr {
        if self.op == CmpOp::Eq {
            return compared(items.into_iter().zip(self.values.iter().cloned()), self.op);
        }
        compared(self.values.iter().cloned().zip(items), self.op)
    }
}

impl Scope<'_> {
    /// `value op ANY (…)`.
    pub(super) fn sought(self, value: &sql::Expr, op: CmpOp) -> Result<Sought, SqlError> {
        let values = entries(value).iter().map(|value| self.asked(value));
        let values = values.collect::<Result<Vec<_>, _>>()?;
        if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
            refuse_nested(value)?;
        }
        Ok(Sought { values, op })
    }

    /// `left op right`, one of which is a tuple.
    pub(super) fn tuples(
        self,
        left: &sql::Expr,
        op: CmpOp,
        right: &sql::Expr,
    ) -> Result<ExprKind, SqlError> {
        if !matches!(op, CmpOp::Eq | CmpOp::Ne) {
            refuse_nested(left)?;
            refuse_nested(right)?;
        }
        Ok(compared(self.pairs(left, right)?, op).kind)
    }

    /// The values of two tuples side by side.
    fn pairs(
        self,
        left: &sql::Expr,
        right: &sql::Expr,
    ) -> Result<impl DoubleEndedIterator<Item = (Expr, Expr)> + use<>, SqlError> {
        let (sql::ExprKind::Tuple(ours), sql::ExprKind::Tuple(theirs)) = (&left.kind, &right.kind)
        else {
            return Err(SqlError::unsupported(Construct::Expression, left.at));
        };
        if ours.len() != theirs.len() {
            return Err(SqlError::unsupported(Construct::Expression, right.at));
        }
        let pairs = ours.iter().zip(theirs);
        let pairs = pairs.map(|(ours, theirs)| {
            Ok::<_, SqlError>((self.beside(ours, theirs)?, self.beside(theirs, ours)?))
        });
        Ok(pairs.collect::<Result<Vec<_>, _>>()?.into_iter())
    }

    /// `tuple [NOT] IN (list)`.
    pub(super) fn tuple_in(
        self,
        tuple: &sql::Expr,
        list: &[sql::Expr],
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let mut any = Vec::with_capacity(list.len());
        for other in list {
            let pairs: Vec<_> = self.pairs(tuple, other)?.collect();
            // It is written once for each of the list.
            if list.len() > 1 && !pairs.iter().all(|(own, _)| is_read(own)) {
                return Err(SqlError::unsupported(Construct::Expression, tuple.at));
            }
            any.push(compared(pairs.into_iter(), CmpOp::Eq));
        }
        let any = either(any);
        Ok(match negation {
            sql::Negation::Plain => any.kind,
            sql::Negation::Negated => negated(any),
        })
    }

    /// `left IS [NOT] DISTINCT FROM right`.
    pub(super) fn is_distinct(
        self,
        left: &sql::Expr,
        right: &sql::Expr,
        negation: sql::Negation,
    ) -> Result<ExprKind, SqlError> {
        let is_tuple = |side: &sql::Expr| matches!(side.kind, sql::ExprKind::Tuple(_));
        let is_distinct = |(one, other): (Expr, Expr)| {
            Expr::new(call(PostgresFunction::Distinct.name(), vec![one, other]))
        };
        let any = if is_tuple(left) || is_tuple(right) {
            either(self.pairs(left, right)?.map(is_distinct).collect())
        } else {
            is_distinct((self.beside(left, right)?, self.beside(right, left)?))
        };
        Ok(match negation {
            sql::Negation::Plain => any.kind,
            sql::Negation::Negated => negated(any),
        })
    }
}

/// The values of `value`, which is one of its own unless it is a tuple.
pub(super) fn entries(value: &sql::Expr) -> &[sql::Expr] {
    if let sql::ExprKind::Tuple(entries) = &value.kind {
        entries
    } else {
        std::slice::from_ref(value)
    }
}

/// Refuses `tuple` where one of its values has within it what is written twice. It is so itself,
/// and those one in another would be four times, and so on.
fn refuse_nested(tuple: &sql::Expr) -> Result<(), SqlError> {
    let is_twice = |expr: &sql::Expr| {
        matches!(
            expr.kind,
            sql::ExprKind::Tuple(_) | sql::ExprKind::Between { .. }
        )
    };
    if entries(tuple).iter().any(|entry| entry.any(&is_twice)) {
        return Err(SqlError::unsupported(Construct::Expression, tuple.at));
    }
    Ok(())
}

/// Whether the values on the left of `pairs` are, as one, `op` those on the right.
///
/// Of `a < b` and the like the first two that are not the same decide: `(a, b) < (c, d)` is
/// `a <= c AND (a < c OR b < d)`, by the first part of which an index may find a row.
fn compared(mut pairs: impl DoubleEndedIterator<Item = (Expr, Expr)>, op: CmpOp) -> Expr {
    let or_same = match op {
        CmpOp::Eq => {
            let all = pairs.map(|(left, right)| compare(left, op, right));
            return joined(all.collect(), ExprKind::And);
        }
        CmpOp::Ne => {
            let any = pairs.map(|(left, right)| compare(left, op, right));
            return either(any.collect());
        }
        CmpOp::Lt | CmpOp::Le => CmpOp::Le,
        CmpOp::Gt | CmpOp::Ge => CmpOp::Ge,
    };
    let strictly = if or_same == CmpOp::Le {
        CmpOp::Lt
    } else {
        CmpOp::Gt
    };
    let last = pairs.next_back();
    let last = last.map(|(left, right)| compare(left, op, right));
    let first = |later: Option<Expr>, (left, right): (Expr, Expr)| {
        let is_past = compare(left.clone(), strictly, right.clone());
        let or_later = either(std::iter::once(is_past).chain(later).collect());
        let is_there = compare(left, or_same, right);
        Some(joined(vec![is_there, or_later], ExprKind::And))
    };
    let all = pairs.rfold(last, first);
    joined(all.into_iter().collect(), ExprKind::And)
}

/// Whether any of `parts` holds.
fn either(parts: Vec<Expr>) -> Expr {
    let is_one = parts.len() == 1;
    let any = joined(parts, ExprKind::Or);
    if is_one {
        any
    } else {
        Expr::new(ExprKind::Paren(Box::new(any)))
    }
}

/// `parts` with `by` between each two.
fn joined(parts: Vec<Expr>, by: fn(Box<Expr>, Box<Expr>) -> ExprKind) -> Expr {
    let both = |left, right| Expr::new(by(Box::new(left), Box::new(right)));
    let nothing = || Expr::new(ExprKind::Literal(Value::Bool(true)));
    balanced(parts, both).unwrap_or_else(nothing)
}

/// `NOT (condition)`
fn negated(condition: Expr) -> ExprKind {
    let is_one = matches!(
        condition.kind,
        ExprKind::Paren(_) | ExprKind::FunctionCall { .. }
    );
    ExprKind::Not(Box::new(if is_one {
        condition
    } else {
        Expr::new(ExprKind::Paren(Box::new(condition)))
    }))
}
